//! The window's side of a call: which account it is on, what the call
//! surface shows, the desktop notification, and the actions the surface
//! pushes, routed to the backend of the account the call belongs to.
//!
//! The call's state comes from the worker that owns it (`Event::Call`); the
//! window never decides what a call is doing, with one exception: a call
//! whose button was just pressed is drawn as placing at once, before the
//! worker has answered, and the worker's updates take over from there. One
//! call at a time across every account, since there is one microphone: an
//! offer to another account while a call is up is declined there.
//!
//! The tones follow the phase: the ringback while the peer's phone rings (the
//! protocol's `<preaccept>`), the ringtone while a call to us waits.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::{App, CALL_FAREWELL, notification_sound};
use crate::backend::{Backend, Command};
use crate::call_tones::Tone;
use crate::calls::{CallPhase, CallUpdate};
use crate::keep_awake::Awake;
use crate::model::{AccountId, Action, CallDirection, Chat, ChatId, Dialog};
use crate::settings::NotificationSound;

/// One person on a group call, as the call screen draws them.
#[derive(Clone, Debug, PartialEq)]
pub struct CallPerson {
    pub id: String,
    pub name: String,
    pub picture: Option<std::path::PathBuf>,
    /// Whether the call service counts them as in the call, not only asked.
    pub joined: bool,
    /// Whether their camera's picture is arriving.
    pub video: bool,
}

/// How long a call may stay placing with no word from its worker before the
/// screen gives up on it. Placing waits on device checks, the camera (whose
/// first use on macOS asks permission) and the peer's devices, so this is
/// generous; it is only there so a lost answer never leaves the screen stuck.
const PLACING_TIMEOUT: Duration = Duration::from_secs(60);

impl App {
    /// Whether a call is up or ringing, on any account.
    pub fn call_live(&self) -> bool {
        self.call.as_ref().is_some_and(|call| call.phase.is_live())
    }

    /// Whether the full call screen is what the reader is looking at: a call
    /// the reader has not stepped away from. A ringing call is answered, not
    /// stepped away from, and a finished one is only saying how it ended.
    pub fn call_surface_open(&self) -> bool {
        self.call
            .as_ref()
            .is_some_and(|call| call.phase.is_live() && call.phase != CallPhase::Incoming)
            && !self.call_surface_hidden
    }

    /// Whether this chat of the account on screen has the live call, which is
    /// what the chat header's call button reflects. A finished call keeps its
    /// snapshot for the farewell, but that is no call to hang up.
    pub fn call_live_here(&self, id: &str) -> bool {
        self.call_account.as_ref() == Some(&self.account().id)
            && self
                .call
                .as_ref()
                .is_some_and(|call| call.chat == id && call.phase.is_live())
    }

    /// Runs `f` with the call's account as the active one, so names and
    /// pictures come from the account the call is on.
    fn with_call_account<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let index = self
            .call_account
            .as_ref()
            .and_then(|id| self.accounts.iter().position(|account| &account.id == id))
            .unwrap_or(self.active);
        let real = std::mem::replace(&mut self.active, index);
        let result = f(self);
        self.active = real;
        result
    }

    /// Whether the call belongs to a chat the lock is hiding right now: a
    /// locked chat says nothing until its folder is open, and a folder is only
    /// ever open for the account on screen.
    pub(crate) fn call_is_private(&self) -> bool {
        let (Some(call), Some(account)) = (&self.call, &self.call_account) else {
            return false;
        };
        let Some(owner) = self.accounts.iter().find(|owner| &owner.id == account) else {
            return false;
        };
        let locked = owner
            .chats
            .iter()
            .any(|chat| chat.id == call.chat && chat.locked);
        let on_screen = !self.events_hidden && owner.id == self.account().id;
        locked && !(on_screen && self.locked_folder_open())
    }

    /// The name the call shows for the other side: the chat's own title (a
    /// group's subject for a group call), or "Locked chat" while the lock
    /// hides it.
    pub fn call_name(&mut self) -> String {
        let Some(call) = self.call.as_ref() else {
            return String::new();
        };
        // A call joined through a link belongs to no chat.
        if call.group.as_ref().is_some_and(|group| group.link) {
            return crate::i18n::gettext(self.locale, "Call link").into_owned();
        }
        let chat = call.chat.clone();
        if self.call_is_private() {
            return crate::i18n::gettext(self.locale, "Locked chat").into_owned();
        }
        self.with_call_account(|app| app.chat_title_of(&chat))
    }

    /// Who rang a group call, by name: `None` for a one-to-one call, whose
    /// chat already says who, and while the lock hides the chat.
    pub fn call_caller_name(&mut self) -> Option<String> {
        let caller = self.call.as_ref()?.group.as_ref()?.caller.clone()?;
        if self.call_is_private() {
            return None;
        }
        Some(self.with_call_account(|app| app.display_name(&caller)))
    }

    /// Ourselves on a group call, as our own tile shows us: our photo under
    /// "You". `None` on a one-to-one call.
    pub fn call_self(&mut self) -> Option<CallPerson> {
        self.call.as_ref()?.group.as_ref()?;
        let you = crate::i18n::gettext(self.locale, "You").into_owned();
        self.with_call_account(|app| {
            let id = app.me.clone().unwrap_or_default();
            Some(CallPerson {
                picture: (!id.is_empty()).then(|| app.avatar(&id)).flatten(),
                name: you,
                id,
                joined: true,
                video: false,
            })
        })
    }

    /// The people on a group call, named and pictured by the call's own
    /// account. Nobody while the lock hides the chat: a member's name says as
    /// much about the chat as its own does.
    pub fn call_people(&mut self) -> Vec<CallPerson> {
        let Some(group) = self.call.as_ref().and_then(|call| call.group.clone()) else {
            return Vec::new();
        };
        if self.call_is_private() {
            return Vec::new();
        }
        self.with_call_account(|app| {
            group
                .participants
                .into_iter()
                .map(|person| CallPerson {
                    name: app.display_name(&person.id),
                    picture: app.avatar(&person.id),
                    joined: person.joined,
                    video: person.video,
                    id: person.id,
                })
                .collect()
        })
    }

    /// The picture the call shows for the other side: none while the chat is
    /// locked, because a photo is the same disclosure the name is.
    pub fn call_avatar(&mut self) -> Option<std::path::PathBuf> {
        let call = self.call.as_ref()?;
        if call.chat.is_empty() {
            return None;
        }
        let chat = call.chat.clone();
        if self.call_is_private() {
            return None;
        }
        self.with_call_account(|app| app.avatar(&chat))
    }

    /// The backend of the account the call is on.
    fn call_backend(&self) -> Option<&Backend> {
        let account = self.call_account.as_ref()?;
        self.accounts
            .iter()
            .find(|owner| &owner.id == account)
            .map(|owner| &owner.backend)
    }

    /// The proxy in the ringing call's current confirmation.
    pub(crate) fn call_proxy_confirmation(&self) -> Option<crate::proxy::CallProxyKey> {
        let (generation, proxy) = self.call_proxy_asked?;
        let call = self.call.as_ref()?;
        (call.generation == generation && self.call_proxy_key() == Some(proxy)).then_some(proxy)
    }

    /// Whether an answer was sent and the call is not up yet.
    pub fn call_being_answered(&self) -> bool {
        self.call
            .as_ref()
            .is_some_and(|call| self.call_answering == Some(call.generation))
    }

    /// Sends a command to the call's own account, whichever is on screen.
    pub(super) fn send_call_command(&self, command: Command) {
        if let Some(backend) = self.call_backend() {
            backend.send(command);
        }
    }

    /// Keep the decoder at source size while the call is out of view, even
    /// when the tray or the lock screen means the call surface never draws.
    pub(super) fn sync_video_area(&mut self, ctx: &egui::Context) {
        let Some(call) = self.call.as_ref().filter(|call| call.group.is_none()) else {
            self.call_video_area = None;
            return;
        };
        if !call.remote_video {
            // Clear only an area sent to this decoder. Audio-only calls never
            // need a viewport, and a hidden resume must start at source size.
            if self
                .call_video_area
                .is_some_and(|(generation, _)| generation == call.generation)
            {
                self.report_video_area(call.generation, [0, 0]);
            }
            return;
        }
        let hidden = self.window_hidden
            || self.call_surface_hidden
            || self.app_lock.is_locked()
            || !self.is_linked()
            || ctx.input(|input| input.viewport().minimized == Some(true));
        let area = if hidden {
            egui::Vec2::ZERO
        } else {
            let mut size = ctx.content_rect().size();
            size.y -= crate::theme::titlebar_inset(ctx);
            size * ctx.pixels_per_point()
        };
        self.report_video_area(call.generation, [area.x as u16, area.y as u16]);
    }

    fn report_video_area(&mut self, generation: u64, pixels: [u16; 2]) {
        if self.call_video_area != Some((generation, pixels)) {
            self.send_call_command(Command::CallVideoArea { generation, pixels });
            self.call_video_area = Some((generation, pixels));
        }
    }

    /// Takes the window in or out of full screen for the call surface. Only
    /// the window moves; the call is not touched.
    fn set_call_fullscreen(&mut self, ctx: &egui::Context, fullscreen: bool) {
        if self.call_fullscreen != fullscreen {
            self.call_fullscreen = fullscreen;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(fullscreen));
        }
    }

    /// Puts a live call back behind the bar when its chat is locked and the
    /// folder closes: otherwise a call opened while the folder was open would
    /// keep painting the whole window after it closed.
    pub(super) fn hide_private_call(&mut self) {
        if self.call_is_private() {
            self.call_surface_hidden = true;
            // No picture lingers for the strip to lift.
            self.drop_call_frames();
        }
    }

    /// Forgets a video call's pictures, so nothing frozen is drawn as live.
    fn drop_call_frames(&mut self) {
        self.call_local_frame = None;
        self.call_remote_frame = None;
        self.call_local_texture = None;
        self.call_remote_texture = None;
        self.call_member_frames.clear();
        self.call_member_textures.clear();
    }

    /// A video call's newest pictures, from the account the call is on.
    pub(crate) fn handle_call_video(
        &mut self,
        local: Option<std::sync::Arc<egui::ColorImage>>,
        remote: Option<std::sync::Arc<egui::ColorImage>>,
        from: Option<String>,
    ) {
        if self.call_account.as_ref() != Some(&self.account().id) || !self.call_live() {
            return;
        }
        if let Some(image) = local {
            self.call_local_frame = Some(image);
        }
        match (remote, from) {
            (Some(image), Some(member)) => {
                self.call_member_frames.insert(member, image);
            }
            (Some(image), None) => self.call_remote_frame = Some(image),
            (None, _) => {}
        }
    }

    /// Applies one call state from the backend of the account being handled.
    ///
    /// A finished call keeps its surface for a moment so the outcome can be
    /// read, then goes; the backend has already released the media.
    pub(super) fn handle_call_update(&mut self, update: CallUpdate) {
        let account = self.account().id.clone();
        let other_account = self
            .call_account
            .as_ref()
            .is_some_and(|current| current != &account);
        if other_account && self.call_live() {
            // One call at a time: an offer to another account while a call is
            // up is declined there, and its later updates are not this call's.
            if update.phase == CallPhase::Incoming {
                self.backend.send(Command::DeclineCall);
            }
            return;
        }
        // The call the reader hung up or declined here already left the
        // screen; whatever the worker still says about it is not drawn.
        if self.call_dismissed == Some(update.generation) {
            return;
        }
        // An older call's update is stale, except that an incoming call takes
        // the place of one that is only being placed: the worker refuses the
        // placing one as busy.
        if !other_account
            && self.call.as_ref().is_some_and(|current| {
                current.generation > update.generation && current.phase != CallPhase::Placing
            })
        {
            return;
        }
        // The end of a call other than the one on screen, such as one placed
        // here and refused because a call to us came first, is not drawn over
        // the live one.
        if !other_account
            && !update.phase.is_live()
            && self.call.as_ref().is_some_and(|current| {
                current.generation != update.generation && current.phase.is_live()
            })
        {
            return;
        }
        if update.phase != CallPhase::Placing {
            self.call_placed = None;
        }
        // A call we announced that no longer rings was picked up or given up:
        // its notification goes, and only its own.
        if update.phase != CallPhase::Incoming && self.call_notified == Some(update.generation) {
            self.call_notified = None;
            self.notifications.clear_call(&account, &update.chat);
        }
        let ringing = update.phase == CallPhase::Incoming
            && self
                .call
                .as_ref()
                .is_none_or(|current| current.generation != update.generation);
        let finished = !update.phase.is_live();
        let incoming = update.direction == CallDirection::Incoming;
        let was_live = self.call_live() && !other_account;
        // A peer who stopped sending video leaves no picture: the last frame
        // is not a live one, so the surface goes back to their photo.
        if !update.remote_video || other_account {
            self.call_remote_frame = None;
        }
        if !update.camera_on || other_account {
            self.call_local_frame = None;
        }
        // Likewise a member whose video stopped, or who left: their tile goes back to their photo.
        let sending: Vec<&str> = update
            .group
            .iter()
            .flat_map(|group| &group.participants)
            .filter(|person| person.video && !other_account)
            .map(|person| person.id.as_str())
            .collect();
        self.call_member_frames
            .retain(|member, _| sending.contains(&member.as_str()));
        self.call_member_textures
            .retain(|member, _| sending.contains(&member.as_str()));
        self.call = Some(update);
        self.call_account = Some(account);
        if finished {
            if !was_live && self.call_surface_until.is_none() {
                // Nothing was drawn for this call, so there is nothing to
                // take down or say farewell to.
                self.call = None;
                self.call_account = None;
                return;
            }
            self.call_surface_until = Some(Instant::now() + CALL_FAREWELL);
            self.drop_call_frames();
            // How a call ended is the reason the surface lingers, but a locked
            // chat still says nothing: its farewell stays behind the bar.
            self.call_surface_hidden = self.call_is_private();
        } else {
            self.call_surface_until = None;
            // A call that has just begun takes the screen, unless its chat is
            // locked: then it waits in the bar under the folder's name.
            if !was_live {
                self.call_surface_hidden = self.call_is_private();
            }
        }
        if finished || incoming {
            self.call_cancel = None;
        }
        self.request_call_repaint();
        if ringing {
            self.notify_incoming_call();
        }
        self.follow_call_phase();
    }

    /// The effective WhatsApp proxy, including the environment fallback.
    fn call_proxy_key(&self) -> Option<crate::proxy::CallProxyKey> {
        #[cfg(any(test, feature = "demo"))]
        if let Some(proxy) = self.proxy_for_calls {
            return proxy;
        }
        if cfg!(test) {
            return None;
        }
        crate::proxy::for_whatsapp().map(|proxy| proxy.call_key())
    }

    /// A proxy that calls would bypass and the reader has not yet accepted.
    pub(crate) fn call_proxy_to_confirm(&self) -> Option<crate::proxy::CallProxyKey> {
        self.call_proxy_key()
            .filter(|proxy| self.settings.remembered_call_proxy.as_ref() != Some(proxy))
    }

    fn remember_call_proxy(&mut self, proxy: crate::proxy::CallProxyKey) {
        self.settings.remembered_call_proxy = Some(proxy);
        self.mark_settings_dirty();
    }

    pub(super) fn clear_stale_call_proxy(&mut self) {
        let current = self.call_proxy_key();
        if self.settings.remembered_call_proxy.is_some()
            && self.settings.remembered_call_proxy != current
        {
            self.settings.remembered_call_proxy = None;
            self.mark_settings_dirty();
        }
        if self
            .call_proxy_asked
            .is_some_and(|(_, asked)| Some(asked) != current)
        {
            self.call_proxy_asked = None;
        }
    }

    /// Places a call from the chat after any required proxy confirmation.
    fn place_call(&mut self, chat: ChatId, video: bool) {
        if self.blocklist.contains(&chat) {
            self.toast_error(crate::i18n::gettext(
                self.locale,
                "Unblock this contact to call them.",
            ));
            return;
        }
        if let Some(proxy) = self.call_proxy_to_confirm() {
            self.dialog = Some(Dialog::ConfirmCallWithoutProxy { chat, video, proxy });
            return;
        }
        self.start_call(chat, video);
    }

    fn start_call(&mut self, chat: ChatId, video: bool) {
        let generation = crate::calls::next_generation();
        let cancel = Arc::new(AtomicBool::new(false));
        let group = crate::model::ChatKind::from_id(&chat) == crate::model::ChatKind::Group;
        self.backend.send(Command::StartCall {
            chat: chat.clone(),
            video,
            generation,
            cancel: Arc::clone(&cancel),
        });
        let mut placing = CallUpdate::placing(generation, chat.to_string(), video);
        if group {
            placing.group = Some(crate::calls::GroupCall::default());
        }
        self.handle_call_update(placing);
        self.call_cancel = Some(cancel);
        self.call_placed = Some(Instant::now());
    }

    /// Joins a call link from a message: drawn as connecting in this same
    /// frame, as a placed call is, while the worker asks to be let in.
    pub(super) fn join_call_link(
        &mut self,
        token: String,
        video: bool,
        proxy: Option<crate::proxy::CallProxyKey>,
    ) {
        if self.call_live() {
            self.toast_error(crate::i18n::gettext(
                self.locale,
                "Hang up the current call first",
            ));
            return;
        }
        if let Some(proxy) = proxy {
            self.remember_call_proxy(proxy);
        }
        let generation = crate::calls::next_generation();
        let cancel = Arc::new(AtomicBool::new(false));
        self.backend.send(Command::JoinCallLink {
            token,
            video,
            generation,
            cancel: Arc::clone(&cancel),
        });
        let mut placing = CallUpdate::placing(generation, String::new(), video);
        placing.group = Some(crate::calls::GroupCall {
            link: true,
            ..crate::calls::GroupCall::default()
        });
        self.handle_call_update(placing);
        self.call_cancel = Some(cancel);
        self.call_placed = Some(Instant::now());
    }

    /// Takes down the call the reader hung up or declined here at once: they
    /// know how it ended, so there is no farewell to wait through. Its
    /// notification goes with it, and the worker's last updates about it are
    /// not drawn again.
    fn dismiss_call(&mut self) {
        if let Some(cancel) = self.call_cancel.take() {
            // A call still being placed is not offered at all.
            cancel.store(true, Ordering::Relaxed);
        }
        let Some(call) = self.call.take() else {
            return;
        };
        self.call_dismissed = Some(call.generation);
        if self.call_notified == Some(call.generation) {
            self.call_notified = None;
            if let Some(account) = self.call_account.clone() {
                self.notifications.clear_call(&account, &call.chat);
            }
        }
        self.call_account = None;
        self.call_surface_until = None;
        self.call_placed = None;
        self.call_rings = None;
        self.drop_call_frames();
        self.follow_call_phase();
        self.request_call_repaint();
    }

    /// Plays the tone the call's phase calls for, and stops the one it no
    /// longer does: the ringback only while the peer's phone rings, the
    /// ringtone only while a call to us waits and its notification may sound.
    /// Keeps the computer awake for as long as the call needs it.
    fn follow_call_phase(&mut self) {
        let tone = match &self.call {
            Some(call)
                if call.phase == CallPhase::Ringing
                    && call.direction == CallDirection::Outgoing =>
            {
                Some(Tone::Ringback)
            }
            Some(call)
                if call.phase == CallPhase::Incoming
                    && self.call_rings == Some(call.generation) =>
            {
                Some(Tone::Ringtone)
            }
            _ => None,
        };
        self.call_tones.set(tone);
        let awake = self.call_awake();
        self.keep_awake.set(awake);
    }

    /// What the call keeps awake: the computer from the moment we call or
    /// answer until the call is over, and the screen too while there is video
    /// to look at. A call that rings here unanswered keeps nothing awake.
    fn call_awake(&self) -> Option<Awake> {
        let call = self.call.as_ref()?;
        if !call.phase.is_live() || call.phase == CallPhase::Incoming {
            return None;
        }
        let members_video = call
            .group
            .iter()
            .flat_map(|group| &group.participants)
            .any(|person| person.video);
        Some(if call.camera_on || call.remote_video || members_video {
            Awake::Screen
        } else {
            Awake::Computer
        })
    }

    /// The tone playing for the call now, if any.
    pub fn call_tone(&self) -> Option<Tone> {
        self.call_tones.current()
    }

    fn request_call_repaint(&self) {
        self.waker.wake();
    }

    /// Tells the desktop a call is waiting: the window may be in the tray or
    /// behind another program. The click brings the window up, where the
    /// call surface waits for Accept or Decline.
    fn notify_incoming_call(&mut self) {
        let Some(call) = self.call.clone() else {
            return;
        };
        if !self.account().settings.notifications {
            return;
        }
        let now = crate::util::now();
        // The chat's own rules: a call in a chat that is muted, archived or
        // locked stays as quiet as a message in it. A caller without a chat
        // row is a stranger, and rings with the ordinary sound.
        let chat_sound = match self.chat(&call.chat) {
            Some(chat) if !call_notification_eligible(chat, now) => return,
            Some(chat) => chat.notification_sound.clone(),
            None => None,
        };
        let (title, body, picture) = if self.app_lock.is_locked() {
            // Behind the app lock the desktop learns that a call came, and
            // nothing about who is calling.
            (
                "ZapFast".to_owned(),
                crate::i18n::gettext(self.locale, "Incoming call").into_owned(),
                None,
            )
        } else {
            // A group call names its group, and in the body who is calling.
            let caller = self.call_caller_name();
            (
                self.call_name(),
                crate::ui::call::incoming_text(self.locale, &call, caller.as_deref()),
                self.call_avatar(),
            )
        };
        // A call rings with the ringtone whenever its notification would make
        // a sound at all, whichever sound that is; with sounds off it only
        // shows. The notification itself stays quiet so the two never play
        // over each other.
        let sound = notification_sound(&self.settings, chat_sound, false, false);
        if sound != NotificationSound::None {
            self.call_rings = Some(call.generation);
        }
        let waker = self.waker.clone();
        self.call_notified = Some(call.generation);
        self.notifications.show(
            self.locale,
            title,
            body,
            picture,
            NotificationSound::None,
            crate::notify::NotificationTarget {
                account: self.account().id.clone(),
                chat: call.chat.clone(),
                message: None,
            },
            std::sync::Arc::clone(&self.notification_opens),
            move || waker.wake(),
            // A ringing call always notifies; the limit is for repeated messages.
            false,
        );
    }

    /// A group call ZapFast cannot join yet (`calls::GROUP_CALLS_ENABLED` is
    /// off), from the backend of the account being handled. It never takes
    /// the call screen and never rings here: while it rings on the phone the
    /// window says who is calling and to answer there, in a notification and
    /// in the window, and once it is over the notification is taken back.
    pub(crate) fn handle_phone_only_call(&mut self, update: CallUpdate) {
        let account = self.account().id.clone();
        if update.phase != CallPhase::Incoming {
            self.notifications.clear_call(&account, &update.chat);
            return;
        }
        let now = crate::util::now();
        let chat = self.chat(&update.chat);
        // A locked chat's call says nothing, as a ringing one does.
        if chat.is_some_and(|chat| chat.locked) {
            return;
        }
        let eligible = chat.is_none_or(|chat| call_notification_eligible(chat, now));
        let chat_sound = chat.and_then(|chat| chat.notification_sound.clone());
        let text = self.phone_only_call_text(&update);
        if !self.app_lock.is_locked() {
            self.toast(text.clone());
        }
        if !self.account().settings.notifications || !eligible {
            return;
        }
        let (title, body, picture) = if self.app_lock.is_locked() {
            (
                "ZapFast".to_owned(),
                crate::i18n::gettext(self.locale, "Incoming call").into_owned(),
                None,
            )
        } else {
            (
                self.chat_title_of(&update.chat),
                text,
                self.avatar(&update.chat),
            )
        };
        // Nothing rings here, so the notification makes the chat's own sound.
        let group = crate::model::ChatKind::from_id(&update.chat) == crate::model::ChatKind::Group;
        let sound = notification_sound(&self.settings, chat_sound, group, false);
        let waker = self.waker.clone();
        self.notifications.show(
            self.locale,
            title,
            body,
            picture,
            sound,
            crate::notify::NotificationTarget {
                account,
                chat: update.chat.clone(),
                message: None,
            },
            std::sync::Arc::clone(&self.notification_opens),
            move || waker.wake(),
            false,
        );
    }

    /// Who is calling which group, and to answer on the phone.
    fn phone_only_call_text(&self, update: &CallUpdate) -> String {
        let caller = update
            .group
            .as_ref()
            .and_then(|group| group.caller.clone())
            .unwrap_or_else(|| update.chat.clone());
        let caller = self.display_name(&caller);
        if crate::model::ChatKind::from_id(&update.chat) == crate::model::ChatKind::Group {
            crate::i18n::fill(
                &crate::i18n::gettext(
                    self.locale,
                    "{caller} is calling {group}. ZapFast can't join group calls yet: answer on your phone.",
                ),
                &[
                    ("caller", &caller),
                    ("group", &self.chat_title_of(&update.chat)),
                ],
            )
        } else {
            // A call among several people with no group behind it.
            crate::i18n::gettext(
                self.locale,
                "{caller} is calling you and others. ZapFast can't join group calls yet: answer on your phone.",
            )
            .replace("{caller}", &caller)
        }
    }

    /// Per-frame upkeep: the farewell's end, a placing call that never heard
    /// back, full screen following the surface, the running timer, and the
    /// call's tone.
    pub(super) fn tick_call(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        if self.call_surface_until.is_some_and(|until| now >= until) {
            self.call_surface_until = None;
            self.call = None;
            self.call_account = None;
            self.drop_call_frames();
        }
        if let Some(placed) = self.call_placed
            && now.duration_since(placed) >= PLACING_TIMEOUT
            && let Some(call) = self
                .call
                .clone()
                .filter(|call| call.phase == CallPhase::Placing)
        {
            log::warn!("[CALL] the call was not placed in time");
            if let Some(cancel) = self.call_cancel.take() {
                cancel.store(true, Ordering::Relaxed);
            }
            self.handle_call_update(call.not_placed());
        }
        // Full screen belongs to the call surface while the reader is looking
        // at it: however the surface was put aside, the window comes back.
        if self.call_fullscreen && !self.call_surface_open() {
            self.set_call_fullscreen(ctx, false);
        }
        self.follow_call_phase();
        if let Some(until) = self.call_surface_until {
            // The farewell goes on time even with nothing else to draw.
            ctx.request_repaint_after(until.saturating_duration_since(now));
        }
        if self.call.as_ref().is_some_and(|call| call.phase.is_live()) {
            // The duration changes every second.
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }

    /// Applies the actions the call surface and the chat header push.
    /// Returns the action back when it is not a call action.
    pub(super) fn apply_call_action(
        &mut self,
        action: Action,
        ctx: &egui::Context,
    ) -> Option<Action> {
        match action {
            Action::StartCall(chat) | Action::StartVideoCall(chat) if self.call_live() => {
                let _ = chat;
                self.toast_error(crate::i18n::gettext(
                    self.locale,
                    "Hang up the current call first",
                ));
            }
            Action::StartCall(chat) => self.place_call(chat, false),
            Action::StartVideoCall(chat) => self.place_call(chat, true),
            Action::CallWithoutProxy { chat, video, proxy } => {
                let asked = Dialog::ConfirmCallWithoutProxy {
                    chat: chat.clone(),
                    video,
                    proxy,
                };
                if self.dialog.as_ref() != Some(&asked) {
                    return None;
                }
                self.dialog = None;
                if self.call_live() {
                    self.toast_error(crate::i18n::gettext(
                        self.locale,
                        "Hang up the current call first",
                    ));
                } else if self.blocklist.contains(&chat) {
                    // Blocked while the question was open: the same answer
                    // as before it was asked.
                    self.toast_error(crate::i18n::gettext(
                        self.locale,
                        "Unblock this contact to call them.",
                    ));
                } else if self.call_proxy_to_confirm() == Some(proxy) {
                    self.remember_call_proxy(proxy);
                    self.start_call(chat, video);
                } else {
                    self.place_call(chat, video);
                }
            }
            Action::SetCallCamera(on) => self.send_call_command(Command::SetCallCamera(on)),
            Action::SetCallCameraDevice(device) => {
                self.send_call_command(Command::SetCallCameraDevice(device));
            }
            action @ (Action::AnswerCall | Action::AnswerCallWithoutProxy(..)) => {
                if let Some(call) = &self.call
                    && call.phase == CallPhase::Incoming
                    && self.call_answering != Some(call.generation)
                {
                    let generation = call.generation;
                    let can_answer =
                        if let Action::AnswerCallWithoutProxy(confirmed, proxy) = action {
                            let allowed = confirmed == generation
                                && self.call_proxy_confirmation() == Some(proxy);
                            if allowed {
                                self.remember_call_proxy(proxy);
                            }
                            allowed
                        } else if let Some(proxy) = self.call_proxy_to_confirm() {
                            self.call_proxy_asked = Some((generation, proxy));
                            false
                        } else {
                            true
                        };
                    if can_answer {
                        self.call_answering = Some(generation);
                        self.send_call_command(Command::AnswerCall);
                    }
                }
            }
            Action::DeclineCall => {
                self.send_call_command(Command::DeclineCall);
                self.dismiss_call();
            }
            Action::HangupCall => {
                self.send_call_command(Command::HangupCall);
                self.dismiss_call();
            }
            Action::SetCallMuted(muted) => self.send_call_command(Command::SetCallMuted(muted)),
            Action::SetCallSpeakerMuted(muted) => {
                self.send_call_command(Command::SetCallSpeakerMuted(muted));
            }
            Action::SetCallMicrophone(device) => {
                self.send_call_command(Command::SetCallMicrophone(device));
            }
            Action::SetCallSpeaker(device) => {
                self.send_call_command(Command::SetCallSpeaker(device));
            }
            Action::LeaveCallSurface => {
                self.call_surface_hidden = true;
                self.call_surface_raise = false;
                self.call_device_menu_open = false;
                ctx.request_repaint();
            }
            // Returning to a locked chat's call cannot lift the lock on its
            // own: it asks for the code instead.
            Action::ReturnToCall if self.call.is_some() => {
                if !self.call_is_private() {
                    self.call_surface_raise = self.call_surface_hidden;
                    self.call_surface_hidden = false;
                    self.composer_tools_open = false;
                    self.open_message_menu = None;
                    self.picker = None;
                    self.reaction_target = None;
                    self.reaction_anchor = None;
                    self.call_device_menu_open = false;
                    ctx.request_repaint();
                } else if self.call_account.as_ref() == Some(&self.account().id) {
                    self.apply(Action::OpenLockedFolder, ctx);
                }
            }
            Action::ReturnToCall => {}
            Action::ToggleCallFullscreen => {
                if self.call.is_some() {
                    let fullscreen = !self.call_fullscreen;
                    self.set_call_fullscreen(ctx, fullscreen);
                }
            }
            other => return Some(other),
        }
        None
    }

    /// Whether the account being removed or unlinked has the call: its
    /// backend ends it, and the surface goes with it.
    pub(super) fn forget_call_of(&mut self, account: &AccountId) {
        if self.call_account.as_ref() == Some(account) {
            self.call = None;
            self.call_account = None;
            self.call_surface_until = None;
            self.call_rings = None;
            self.call_cancel = None;
            self.call_placed = None;
            self.drop_call_frames();
            self.follow_call_phase();
        }
    }
}

/// Whether a call in this chat may raise a notification: the quiet rules a
/// message follows, without the unread one, since a call often comes to a
/// chat with nothing unread.
pub(super) fn call_notification_eligible(chat: &Chat, now: i64) -> bool {
    !chat.archived && !chat.muted(now) && !chat.locked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::Account;
    use crate::backend::LinkStatus;
    use crate::calls::CallOutcome;
    use crate::model::{CallDirection, Dialog};
    use crate::paths::AppDirs;
    use crate::settings::Settings;

    const ADA: &str = "15550001111@s.whatsapp.net";

    /// A window with one account whose commands a test can read.
    fn app(directory: &std::path::Path) -> (App, tokio::sync::mpsc::UnboundedReceiver<Command>) {
        let mut app = App::headless(AppDirs::under(directory), Settings::default()).0;
        let (backend, commands) = Backend::recording();
        app.backend = backend;
        app.chats.push(Chat::new(ADA.into(), "Ada".into()));
        (app, commands)
    }

    /// Adds a second account, not on screen, with its own command queue.
    fn second_account(app: &mut App) -> tokio::sync::mpsc::UnboundedReceiver<Command> {
        let mut second = Account::detached(
            &app.dirs,
            AccountId::parse("2").unwrap(),
            crate::settings::AccountSettings::default(),
        )
        .unwrap()
        .0;
        let (backend, commands) = Backend::recording();
        second.backend = backend;
        second.link = LinkStatus::Connected;
        second
            .chats
            .push(Chat::new(ADA.into(), "Ada at work".into()));
        app.accounts.push(second);
        commands
    }

    fn sent(commands: &mut tokio::sync::mpsc::UnboundedReceiver<Command>) -> Vec<Command> {
        std::iter::from_fn(|| commands.try_recv().ok()).collect()
    }

    fn update(generation: u64, phase: CallPhase) -> CallUpdate {
        CallUpdate {
            generation,
            chat: ADA.to_owned(),
            direction: CallDirection::Incoming,
            video: false,
            phase,
            started: (phase == CallPhase::Active).then(Instant::now),
            muted: false,
            camera_on: false,
            speaker_muted: false,
            remote_video: false,
            video_requested: false,
            outcome: None,
            peer_audio: None,
            lost_devices: Vec::new(),
            microphone: None,
            speaker: None,
            camera: None,
            group: None,
        }
    }

    fn ended(generation: u64, outcome: CallOutcome) -> CallUpdate {
        let mut update = update(generation, CallPhase::Ended);
        update.outcome = Some(outcome);
        update
    }

    #[test]
    fn a_ringing_call_takes_the_screen_and_is_announced_once() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _) = app(directory.path());
        app.handle_call_update(update(1, CallPhase::Incoming));
        assert!(app.call_live());
        assert!(!app.call_surface_hidden, "a ringing call takes the screen");
        assert!(
            !app.call_surface_open(),
            "but it is answered, not stepped away from"
        );
        assert_eq!(app.notifications.shown.len(), 1, "the desktop is told");
        assert_eq!(app.notifications.shown[0].title, "Ada");
        // The same call again is not a second ring.
        app.handle_call_update(update(1, CallPhase::Incoming));
        assert_eq!(app.notifications.shown.len(), 1);
        // Answered, its notification is taken back and the call stays up.
        app.handle_call_update(update(1, CallPhase::Active));
        assert_eq!(app.call_notified, None);
        assert!(app.call_surface_open(), "the running call is the screen");
    }

    #[test]
    fn a_call_that_ends_says_how_then_goes() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _) = app(directory.path());
        let ctx = egui::Context::default();
        app.handle_call_update(update(1, CallPhase::Active));
        app.apply(Action::LeaveCallSurface, &ctx);
        app.handle_call_update(ended(1, CallOutcome::Answered));
        assert!(
            !app.call_surface_hidden,
            "a call that ended is never left behind the strip"
        );
        assert!(app.call.is_some(), "the farewell is on screen");
        assert!(!app.call_live_here(ADA), "but the header offers a new call");
        app.call_surface_until = Some(Instant::now() - Duration::from_secs(1));
        app.tick_call(&ctx);
        assert!(app.call.is_none(), "and then it goes");
        assert!(app.call_account.is_none());
    }

    #[test]
    fn a_finished_call_nobody_saw_is_not_drawn() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _) = app(directory.path());
        app.handle_call_update(ended(3, CallOutcome::Failed));
        assert!(app.call.is_none());
    }

    #[test]
    fn stepping_away_and_full_screen_leave_the_call_alone() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut commands) = app(directory.path());
        let ctx = egui::Context::default();
        app.handle_call_update(update(1, CallPhase::Active));
        app.apply(Action::LeaveCallSurface, &ctx);
        assert!(app.call_surface_hidden);
        assert!(!app.call_surface_open(), "the strip shows instead");
        app.apply(Action::ReturnToCall, &ctx);
        assert!(app.call_surface_open());
        app.apply(Action::ToggleCallFullscreen, &ctx);
        assert!(app.call_fullscreen);
        app.apply(Action::ToggleCallFullscreen, &ctx);
        assert!(!app.call_fullscreen);
        app.apply(Action::OpenChat(ADA.into()), &ctx);
        assert!(
            !sent(&mut commands)
                .iter()
                .any(|command| matches!(command, Command::HangupCall)),
            "none of that hangs up"
        );
        app.apply(Action::HangupCall, &ctx);
        assert!(
            sent(&mut commands)
                .iter()
                .any(|command| matches!(command, Command::HangupCall)),
            "the hang-up button does"
        );
    }

    #[test]
    fn a_call_that_ends_puts_the_window_back_out_of_full_screen() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _) = app(directory.path());
        let ctx = egui::Context::default();
        app.handle_call_update(update(1, CallPhase::Active));
        app.apply(Action::ToggleCallFullscreen, &ctx);
        app.handle_call_update(ended(1, CallOutcome::Answered));
        app.tick_call(&ctx);
        assert!(!app.call_fullscreen);
    }

    #[test]
    fn hiding_the_window_keeps_the_call_and_drops_full_screen() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut commands) = app(directory.path());
        app.handle_call_update(update(1, CallPhase::Active));
        app.call_fullscreen = true;
        app.window_gone();
        assert!(app.call_live(), "a hidden window is still a call");
        assert!(!app.call_fullscreen);
        assert!(sent(&mut commands).is_empty());
    }

    #[test]
    fn a_locked_chat_says_nothing_on_a_call_until_its_folder_opens() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _) = app(directory.path());
        let ctx = egui::Context::default();
        app.chats[0].locked = true;
        app.settings.set_chat_lock_code(Some("test-code"));
        app.handle_call_update(update(1, CallPhase::Incoming));
        assert!(
            app.call_surface_hidden,
            "the locked caller waits in the strip"
        );
        assert_eq!(app.call_name(), "Locked chat");
        assert!(app.call_avatar().is_none(), "no photo either");
        assert!(
            app.notifications.shown.is_empty(),
            "a locked chat's call is as quiet as its messages"
        );
        // Returning asks for the code instead of lifting the lock.
        app.apply(Action::ReturnToCall, &ctx);
        assert!(app.call_surface_hidden);
        assert_eq!(app.dialog, Some(Dialog::UnlockLockedChats));
        app.apply(Action::UnlockLockedFolder("test-code".into()), &ctx);
        assert_eq!(app.call_name(), "Ada");
        app.apply(Action::ReturnToCall, &ctx);
        assert!(!app.call_surface_hidden);
        // Closing the folder sends the call back behind the strip.
        app.close_locked_folder();
        assert!(app.call_surface_hidden);
    }

    /// A group member's picture stays on their tile while their video runs, and goes when it
    /// stops; it never stands in for a one-to-one peer's.
    #[test]
    fn a_members_picture_lasts_as_long_as_their_video() {
        use crate::calls::{GroupCall, Participant};
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _) = app(directory.path());
        let with = |video: bool| {
            let mut update = update(1, CallPhase::Active);
            update.video = true;
            update.group = Some(GroupCall {
                link: false,
                caller: None,
                participants: vec![Participant {
                    id: ADA.to_owned(),
                    joined: true,
                    video,
                }],
            });
            update
        };
        app.handle_call_update(with(false));
        let image = Arc::new(egui::ColorImage::filled([2, 2], egui::Color32::BLACK));
        app.handle_call_video(None, Some(image), Some(ADA.to_owned()));
        app.handle_call_update(with(true));
        assert!(app.call_member_frames.contains_key(ADA));
        assert!(app.call_remote_frame.is_none(), "not a one-to-one picture");
        assert!(app.call_people()[0].video);
        app.handle_call_update(with(false));
        assert!(
            app.call_member_frames.is_empty(),
            "a stopped camera leaves no frozen picture"
        );
    }

    /// A call link from a message is joined here rather than opened in the browser, and is
    /// drawn at once under the link's name, with no chat behind it.
    /// A group call ZapFast cannot join yet never takes the screen or rings:
    /// the desktop and the window say who is calling which group, and to
    /// answer on the phone, and the notification goes once the call is over.
    #[test]
    fn a_group_call_on_the_phone_only_is_told_not_rung() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut commands) = app(directory.path());
        let group = "120363000000000009@g.us";
        app.chats.push(Chat::new(group.into(), "Book club".into()));
        let mut ringing = update(4, CallPhase::Incoming);
        ringing.chat = group.to_owned();
        ringing.group = Some(crate::calls::GroupCall {
            caller: Some(ADA.to_owned()),
            ..crate::calls::GroupCall::default()
        });
        app.apply_backend_event(
            crate::backend::Event::PhoneOnlyCall(Box::new(ringing.clone())),
            true,
        );
        assert!(app.call.is_none(), "no call screen");
        assert_eq!(app.call_tone(), None, "nothing rings here");
        let sent = sent(&mut commands);
        assert!(
            !sent
                .iter()
                .any(|command| matches!(command, Command::DeclineCall)),
            "nothing is declined: {sent:?}"
        );
        let said =
            "Ada is calling Book club. ZapFast can't join group calls yet: answer on your phone.";
        assert_eq!(app.notifications.shown.len(), 1);
        assert_eq!(app.notifications.shown[0].title, "Book club");
        assert_eq!(app.notifications.shown[0].body, said);
        assert!(app.toasts.iter().any(|toast| toast.message == said));

        // In German, in German.
        app.locale = crate::i18n::Locale::German;
        app.handle_phone_only_call(ringing.clone());
        assert_ne!(app.notifications.shown[1].body, said, "translated");

        // Over: nothing more is said.
        let mut over = ringing;
        over.phase = CallPhase::Ended;
        over.outcome = Some(CallOutcome::AnsweredElsewhere);
        app.handle_phone_only_call(over);
        assert_eq!(app.notifications.shown.len(), 2);
        assert!(app.call.is_none());
    }

    /// With group calls off a call link is not joined: the window says why.
    #[test]
    fn with_group_calls_off_a_call_link_is_not_joined() {
        let _off = crate::calls::override_group_calls(false);
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut commands) = app(directory.path());
        let ctx = egui::Context::default();
        app.apply(
            Action::OpenUrl("https://call.whatsapp.com/video/AbCdEf1234567890".to_owned()),
            &ctx,
        );
        assert!(sent(&mut commands).is_empty());
        assert!(app.call.is_none());
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.message == crate::calls::CALL_LINKS_OFF)
        );
    }

    /// Placing calls and joining call links share the remembered proxy.
    #[test]
    fn with_a_proxy_a_call_asks_before_it_starts() {
        let _on = crate::calls::override_group_calls(true);
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut commands) = app(directory.path());
        let proxy = [1; 32];
        app.proxy_for_calls = Some(Some(proxy));
        let ctx = egui::Context::default();

        app.apply(Action::StartVideoCall(ADA.into()), &ctx);
        assert!(self::sent(&mut commands).is_empty());
        assert!(app.call.is_none());
        assert_eq!(
            app.dialog,
            Some(Dialog::ConfirmCallWithoutProxy {
                chat: ADA.into(),
                video: true,
                proxy,
            })
        );
        // A contact blocked while the question was open is not called.
        app.blocklist.ids = Some([ADA.to_owned()].into());
        app.apply(
            Action::CallWithoutProxy {
                chat: ADA.into(),
                video: true,
                proxy,
            },
            &ctx,
        );
        assert!(self::sent(&mut commands).is_empty());
        assert!(app.call.is_none());
        assert_eq!(app.settings.remembered_call_proxy, None);
        app.blocklist.ids = None;

        app.apply(
            Action::OpenUrl("https://call.whatsapp.com/voice/AbCdEf1234567890".to_owned()),
            &ctx,
        );
        assert!(self::sent(&mut commands).is_empty());
        assert_eq!(
            app.dialog,
            Some(Dialog::ConfirmJoinCallLink {
                token: "AbCdEf1234567890".to_owned(),
                video: false,
                proxy: Some(proxy),
            })
        );
        app.apply(
            Action::JoinCallLink {
                token: "AbCdEf1234567890".to_owned(),
                video: false,
                proxy: Some(proxy),
            },
            &ctx,
        );
        assert!(app.dialog.is_none(), "one question, not two");
        assert!(matches!(
            self::sent(&mut commands).as_slice(),
            [Command::JoinCallLink { video: false, .. }]
        ));
        assert_eq!(app.settings.remembered_call_proxy, Some(proxy));
        app.apply(Action::HangupCall, &ctx);
        let _ = self::sent(&mut commands);
        app.apply(Action::StartVideoCall(ADA.into()), &ctx);
        assert!(app.dialog.is_none());
        assert!(matches!(
            self::sent(&mut commands).as_slice(),
            [Command::StartCall { chat, video: true, .. }] if chat == ADA
        ));
    }

    #[test]
    fn placing_a_call_rechecks_the_proxy_when_the_warning_is_open() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut commands) = app(directory.path());
        let ctx = egui::Context::default();
        let old_proxy = [1; 32];
        let new_proxy = [2; 32];
        app.proxy_for_calls = Some(Some(old_proxy));
        app.apply(Action::StartCall(ADA.into()), &ctx);
        app.proxy_for_calls = Some(Some(new_proxy));
        let confirm = |proxy| Action::CallWithoutProxy {
            chat: ADA.into(),
            video: false,
            proxy,
        };
        app.apply(confirm(old_proxy), &ctx);
        assert!(sent(&mut commands).is_empty());
        assert_eq!(app.settings.remembered_call_proxy, None);
        assert_eq!(
            app.dialog,
            Some(Dialog::ConfirmCallWithoutProxy {
                chat: ADA.into(),
                video: false,
                proxy: new_proxy,
            })
        );
        app.apply(confirm(new_proxy), &ctx);
        assert!(matches!(
            sent(&mut commands).as_slice(),
            [Command::StartCall { chat, video: false, .. }] if chat == ADA
        ));
        assert_eq!(app.settings.remembered_call_proxy, Some(new_proxy));
    }

    #[test]
    fn a_call_link_is_joined_here() {
        let _on = crate::calls::override_group_calls(true);
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut commands) = app(directory.path());
        let ctx = egui::Context::default();
        // Clicking the link only asks: the microphone stays off until the
        // reader says to join.
        app.apply(
            Action::OpenUrl("https://call.whatsapp.com/video/AbCdEf1234567890".to_owned()),
            &ctx,
        );
        assert!(self::sent(&mut commands).is_empty());
        assert!(app.call.is_none());
        assert_eq!(
            app.dialog,
            Some(crate::model::Dialog::ConfirmJoinCallLink {
                token: "AbCdEf1234567890".to_owned(),
                video: true,
                proxy: None,
            })
        );
        app.apply(
            Action::JoinCallLink {
                token: "AbCdEf1234567890".to_owned(),
                video: true,
                proxy: None,
            },
            &ctx,
        );
        assert!(app.dialog.is_none());
        let sent = sent(&mut commands);
        assert!(
            matches!(
                sent.as_slice(),
                [Command::JoinCallLink { token, video: true, .. }] if token == "AbCdEf1234567890"
            ),
            "{sent:?}"
        );
        let call = app.call.clone().expect("on screen at once");
        assert_eq!(call.phase, CallPhase::Placing);
        assert_eq!(app.call_name(), "Call link");
        assert!(app.call_avatar().is_none());
        // A second link while that call is up is not joined.
        let second_token = "ZyXwVu0987654321";
        app.apply(
            Action::OpenUrl(format!("https://call.whatsapp.com/voice/{second_token}")),
            &ctx,
        );
        assert_eq!(
            app.dialog,
            Some(Dialog::ConfirmJoinCallLink {
                token: second_token.to_owned(),
                video: false,
                proxy: None,
            })
        );
        app.apply(
            Action::JoinCallLink {
                token: second_token.to_owned(),
                video: false,
                proxy: None,
            },
            &ctx,
        );
        assert!(self::sent(&mut commands).is_empty());
        assert!(app.dialog.is_none());
        assert_eq!(
            app.call.as_ref().map(|current| current.generation),
            Some(call.generation)
        );
    }

    #[test]
    fn a_call_in_a_muted_chat_is_not_announced() {
        let now = crate::util::now();
        let mut chat = Chat::new(ADA.into(), "Ada".into());
        assert!(call_notification_eligible(&chat, now));
        chat.muted_until = Some(now + 3600);
        assert!(!call_notification_eligible(&chat, now));
        chat.muted_until = None;
        chat.archived = true;
        assert!(!call_notification_eligible(&chat, now));
        chat.archived = false;
        chat.locked = true;
        assert!(!call_notification_eligible(&chat, now));
    }

    /// A ringing call with a proxy needs an explicit answer for its own generation.
    #[test]
    fn with_a_proxy_accept_asks_before_it_answers() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut commands) = app(directory.path());
        let proxy = [1; 32];
        let other_proxy = [2; 32];
        app.proxy_for_calls = Some(Some(proxy));
        let ctx = egui::Context::default();
        app.handle_call_update(update(1, CallPhase::Incoming));
        let _ = sent(&mut commands);
        app.apply(Action::AnswerCall, &ctx);
        app.apply(Action::AnswerCall, &ctx);
        assert_eq!(app.call_proxy_confirmation(), Some(proxy));
        assert!(!app.call_being_answered());
        assert!(
            !sent(&mut commands)
                .iter()
                .any(|command| matches!(command, Command::AnswerCall))
        );
        app.apply(Action::AnswerCallWithoutProxy(1, proxy), &ctx);
        assert!(app.call_being_answered());
        assert!(
            sent(&mut commands)
                .iter()
                .any(|command| matches!(command, Command::AnswerCall))
        );
        app.save_settings();
        assert!(app.files.flush(Duration::from_secs(10)));
        let saved = crate::settings::Settings::load(&app.dirs.settings_file());
        assert_eq!(saved.remembered_call_proxy, Some(proxy));

        // The next call on the same proxy answers in one step.
        app.handle_call_update(update(1, CallPhase::Ended));
        app.dismiss_call();
        app.handle_call_update(update(2, CallPhase::Incoming));
        app.apply(Action::AnswerCall, &ctx);
        assert!(app.call_being_answered());
        assert!(
            sent(&mut commands)
                .iter()
                .any(|command| matches!(command, Command::AnswerCall))
        );

        app.handle_call_update(update(2, CallPhase::Ended));
        app.dismiss_call();
        app.proxy_for_calls = Some(Some(other_proxy));
        app.clear_stale_call_proxy();
        assert_eq!(app.settings.remembered_call_proxy, None);
        app.handle_call_update(update(3, CallPhase::Incoming));
        app.apply(Action::AnswerCallWithoutProxy(3, other_proxy), &ctx);
        assert!(!app.call_being_answered());
        app.apply(Action::AnswerCall, &ctx);
        assert_eq!(app.call_proxy_confirmation(), Some(other_proxy));
        app.apply(Action::AnswerCallWithoutProxy(1, other_proxy), &ctx);
        app.apply(Action::AnswerCallWithoutProxy(3, proxy), &ctx);
        assert!(!app.call_being_answered());
        assert!(
            !sent(&mut commands)
                .iter()
                .any(|command| matches!(command, Command::AnswerCall))
        );
        app.apply(Action::AnswerCallWithoutProxy(3, other_proxy), &ctx);
        assert!(app.call_being_answered());
        assert_eq!(app.settings.remembered_call_proxy, Some(other_proxy));
    }

    /// Answering takes seconds while the call keeps ringing on screen: Accept is disabled and a
    /// second click sends nothing, so it cannot reach the call it just answered (#1024).
    #[test]
    fn accept_is_sent_once_per_call() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut commands) = app(directory.path());
        let ctx = egui::Context::default();
        let answers = |commands: Vec<Command>| {
            commands
                .into_iter()
                .filter(|command| matches!(command, Command::AnswerCall))
                .count()
        };
        app.handle_call_update(update(1, CallPhase::Incoming));
        assert!(!app.call_being_answered());
        app.apply(Action::AnswerCall, &ctx);
        assert!(
            app.call_being_answered(),
            "Accept is disabled while answering"
        );
        app.apply(Action::AnswerCall, &ctx);
        assert_eq!(answers(sent(&mut commands)), 1);
        // The next call is answered afresh.
        app.handle_call_update(update(1, CallPhase::Ended));
        app.dismiss_call();
        app.handle_call_update(update(2, CallPhase::Incoming));
        assert!(!app.call_being_answered());
        app.apply(Action::AnswerCall, &ctx);
        assert_eq!(answers(sent(&mut commands)), 1);
    }

    #[test]
    fn the_video_area_is_sent_once_per_size_and_call_to_its_own_account() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut first) = app(directory.path());
        let mut second = second_account(&mut app);
        app.active = 1;
        let mut call = update(1, CallPhase::Active);
        call.video = true;
        call.remote_video = true;
        app.handle_call_update(call.clone());
        app.active = 0;
        app.link = LinkStatus::Connected;
        app.call_surface_hidden = false;
        app.window_hidden = false;
        let ctx = egui::Context::default();
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(640.0, 360.0),
            )),
            ..Default::default()
        };
        let viewport = input.viewports.entry(egui::ViewportId::ROOT).or_default();
        viewport.native_pixels_per_point = Some(2.0);
        viewport.fullscreen = Some(true);
        ctx.begin_pass(input);
        app.sync_video_area(&ctx);
        app.sync_video_area(&ctx);
        app.window_hidden = true;
        app.sync_video_area(&ctx);
        app.window_hidden = false;
        app.sync_video_area(&ctx);
        app.call.as_mut().unwrap().remote_video = false;
        app.sync_video_area(&ctx);
        app.sync_video_area(&ctx);
        app.window_hidden = true;
        app.call.as_mut().unwrap().remote_video = true;
        app.sync_video_area(&ctx);
        app.window_hidden = false;
        app.sync_video_area(&ctx);
        call.generation += 1;
        app.report_video_area(call.generation, [1280, 720]);
        ctx.end_pass().drop_without_applying_deltas();
        let areas = |commands: Vec<Command>| {
            commands
                .into_iter()
                .filter_map(|command| match command {
                    Command::CallVideoArea { generation, pixels } => Some((generation, pixels)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(areas(sent(&mut first)).is_empty());
        assert_eq!(
            areas(sent(&mut second)),
            [
                (1, [1280, 720]),
                (1, [0, 0]),
                (1, [1280, 720]),
                (1, [0, 0]),
                (1, [1280, 720]),
                (2, [1280, 720])
            ]
        );
    }

    #[test]
    fn the_calls_actions_reach_the_account_it_is_on() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut first) = app(directory.path());
        let mut second = second_account(&mut app);
        let ctx = egui::Context::default();
        // The second account rings while the first is on screen.
        app.active = 1;
        app.handle_call_update(update(1, CallPhase::Incoming));
        app.active = 0;
        assert_eq!(app.call_account, AccountId::parse("2"));
        assert_eq!(app.call_name(), "Ada at work", "named by its own account");
        assert!(
            !app.call_live_here(ADA),
            "the account on screen has no call"
        );
        app.apply(Action::AnswerCall, &ctx);
        app.apply(Action::SetCallMuted(true), &ctx);
        app.apply(Action::SetCallSpeakerMuted(true), &ctx);
        let calls = |commands: Vec<Command>| -> Vec<Command> {
            commands
                .into_iter()
                .filter(|command| {
                    matches!(
                        command,
                        Command::AnswerCall
                            | Command::SetCallMuted(_)
                            | Command::SetCallSpeakerMuted(_)
                    )
                })
                .collect()
        };
        assert!(
            calls(sent(&mut first)).is_empty(),
            "not the account on screen"
        );
        assert!(matches!(
            calls(sent(&mut second)).as_slice(),
            [
                Command::AnswerCall,
                Command::SetCallMuted(true),
                Command::SetCallSpeakerMuted(true)
            ]
        ));
    }

    #[test]
    fn a_second_accounts_offer_is_declined_while_a_call_is_up() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut first) = app(directory.path());
        let mut second = second_account(&mut app);
        let ctx = egui::Context::default();
        app.handle_call_update(update(1, CallPhase::Active));
        app.active = 1;
        app.handle_call_update(update(2, CallPhase::Incoming));
        app.active = 0;
        assert!(matches!(
            sent(&mut second).as_slice(),
            [Command::DeclineCall]
        ));
        assert_eq!(app.call.as_ref().map(|call| call.generation), Some(1));
        assert_eq!(app.call_account, Some(AccountId::first()));
        // And no second call is started from the window either.
        app.apply(Action::StartCall(ADA.into()), &ctx);
        assert!(sent(&mut first).is_empty());
    }

    #[test]
    fn removing_the_calls_account_takes_its_surface_away() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _) = app(directory.path());
        let _second = second_account(&mut app);
        app.active = 1;
        app.handle_call_update(update(1, CallPhase::Active));
        app.active = 0;
        app.forget_call_of(&AccountId::parse("2").unwrap());
        assert!(app.call.is_none());
    }

    /// An update from the worker about a call placed here.
    fn outgoing(generation: u64, phase: CallPhase) -> CallUpdate {
        let mut update = update(generation, phase);
        update.direction = CallDirection::Outgoing;
        update
    }

    /// Presses the call button, and returns the generation and the cancel
    /// flag the worker was handed.
    fn press_call(
        app: &mut App,
        commands: &mut tokio::sync::mpsc::UnboundedReceiver<Command>,
        video: bool,
    ) -> (u64, Arc<AtomicBool>) {
        let ctx = egui::Context::default();
        let action = if video {
            Action::StartVideoCall(ADA.into())
        } else {
            Action::StartCall(ADA.into())
        };
        app.apply(action, &ctx);
        let sent = sent(commands);
        let [
            Command::StartCall {
                chat,
                video: offered,
                generation,
                cancel,
            },
        ] = sent.as_slice()
        else {
            panic!("one StartCall, got {sent:?}");
        };
        assert_eq!(chat.as_str(), ADA);
        assert_eq!(*offered, video);
        (*generation, Arc::clone(cancel))
    }

    /// A group's call button starts a call in the group, drawn as the group's
    /// call from the first frame; WhatsApp refusing it for the account says
    /// so in plain words, in the reader's language.
    #[test]
    fn a_groups_call_button_starts_a_group_call() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut commands) = app(directory.path());
        let ctx = egui::Context::default();
        let group = "120363000000000009@g.us";
        app.apply(Action::StartVideoCall(group.into()), &ctx);
        let sent = sent(&mut commands);
        assert!(
            matches!(
                sent.as_slice(),
                [Command::StartCall { chat, video: true, .. }] if chat.as_str() == group
            ),
            "{sent:?}"
        );
        let call = app.call.clone().expect("the call is on screen at once");
        assert_eq!(call.phase, CallPhase::Placing);
        assert!(call.group.is_some_and(|group| !group.link));
        assert!(app.call_live_here(group), "the header offers to hang up");

        app.locale = crate::i18n::Locale::German;
        app.apply_backend_event(
            crate::backend::Event::Error(crate::calls::GROUP_CALLS_NOT_ENABLED.to_owned()),
            true,
        );
        let toast = app.toasts.last().expect("the refusal is told");
        assert_ne!(
            toast.message,
            crate::calls::GROUP_CALLS_NOT_ENABLED,
            "translated"
        );
    }

    #[test]
    fn a_call_shows_connecting_the_moment_its_button_is_pressed() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut commands) = app(directory.path());
        let ctx = egui::Context::default();
        let (generation, _) = press_call(&mut app, &mut commands, true);
        // In the same apply, before the worker has said anything.
        let call = app.call.clone().expect("the call is on screen at once");
        assert_eq!(call.phase, CallPhase::Placing);
        assert_eq!(call.generation, generation);
        assert!(call.video);
        assert!(app.call_surface_open());
        assert!(app.call_live_here(ADA), "the header offers to hang up");
        assert_eq!(app.call_name(), "Ada");
        assert_eq!(
            crate::ui::call::status(app.locale, &call),
            "Connecting…".to_owned()
        );
        assert_eq!(app.call_tone(), None, "nothing rings yet");
        // A second press while it is placing does not place a second call.
        app.apply(Action::StartCall(ADA.into()), &ctx);
        assert!(sent(&mut commands).is_empty());

        // The protocol moves it on: offer out, the peer's phone rings, answered.
        app.handle_call_update(outgoing(generation, CallPhase::Dialing));
        assert_eq!(app.call.as_ref().unwrap().phase, CallPhase::Dialing);
        assert_eq!(app.call_tone(), None, "no device has said it rings");
        app.handle_call_update(outgoing(generation, CallPhase::Ringing));
        assert_eq!(app.call_tone(), Some(Tone::Ringback));
        app.tick_call(&ctx);
        assert_eq!(app.call_tone(), Some(Tone::Ringback), "it keeps ringing");
        app.handle_call_update(outgoing(generation, CallPhase::Connecting));
        assert_eq!(app.call_tone(), None, "the answer stops the ringback");
        app.handle_call_update(outgoing(generation, CallPhase::Active));
        assert!(app.call_surface_open());

        // The peer hangs up: "Call ended" for about a second and a half.
        let mut over = outgoing(generation, CallPhase::Ended);
        over.outcome = Some(CallOutcome::Answered);
        let before = Instant::now();
        app.handle_call_update(over);
        let until = app.call_surface_until.expect("a farewell");
        let lingers = until.duration_since(before);
        assert!(
            lingers >= CALL_FAREWELL && lingers < Duration::from_millis(1600),
            "{lingers:?}"
        );
        app.tick_call(&ctx);
        assert!(app.call.is_some(), "still saying how it ended");
        app.call_surface_until = Some(Instant::now() - Duration::from_millis(1));
        app.tick_call(&ctx);
        assert!(app.call.is_none(), "and then it goes");
    }

    /// The computer stays awake from our press or answer until the call is
    /// over, the screen only while there is video (#1677).
    #[test]
    fn a_call_keeps_the_computer_awake_and_video_the_screen() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut commands) = app(directory.path());
        assert_eq!(app.keep_awake.current(), None);
        let (generation, _) = press_call(&mut app, &mut commands, false);
        assert_eq!(app.keep_awake.current(), Some(Awake::Computer));
        let mut call = outgoing(generation, CallPhase::Active);
        app.handle_call_update(call.clone());
        assert_eq!(app.keep_awake.current(), Some(Awake::Computer));
        for (ours, theirs) in [(true, false), (false, true), (true, true)] {
            call.camera_on = ours;
            call.remote_video = theirs;
            app.handle_call_update(call.clone());
            assert_eq!(app.keep_awake.current(), Some(Awake::Screen));
        }
        call.camera_on = false;
        call.remote_video = false;
        app.handle_call_update(call.clone());
        assert_eq!(app.keep_awake.current(), Some(Awake::Computer));
        call.phase = CallPhase::Ended;
        call.outcome = Some(CallOutcome::Answered);
        app.handle_call_update(call);
        assert!(app.call.is_some(), "the farewell is still on screen");
        assert_eq!(app.keep_awake.current(), None, "but nothing is held");

        // One that rings here holds nothing until it is answered, and hanging
        // up lets go at once.
        let mut ringing = outgoing(generation + 1, CallPhase::Incoming);
        ringing.direction = CallDirection::Incoming;
        app.handle_call_update(ringing.clone());
        assert_eq!(app.keep_awake.current(), None);
        ringing.phase = CallPhase::Accepted;
        app.handle_call_update(ringing);
        assert_eq!(app.keep_awake.current(), Some(Awake::Computer));
        app.apply(Action::HangupCall, &egui::Context::default());
        assert_eq!(app.keep_awake.current(), None);
    }

    #[test]
    fn the_peer_declining_stops_the_ringback_and_says_so_briefly() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut commands) = app(directory.path());
        let (generation, _) = press_call(&mut app, &mut commands, false);
        app.handle_call_update(outgoing(generation, CallPhase::Ringing));
        assert_eq!(app.call_tone(), Some(Tone::Ringback));
        let mut declined = outgoing(generation, CallPhase::Failed);
        declined.outcome = Some(CallOutcome::Declined);
        app.handle_call_update(declined);
        assert_eq!(app.call_tone(), None);
        assert_eq!(
            crate::ui::call::status(app.locale, app.call.as_ref().unwrap()),
            "Declined".to_owned()
        );
        assert!(app.call_surface_until.is_some(), "shown briefly, then gone");
    }

    #[test]
    fn hanging_up_while_connecting_never_rings_the_peer() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut commands) = app(directory.path());
        let ctx = egui::Context::default();
        let (generation, cancel) = press_call(&mut app, &mut commands, false);
        app.apply(Action::HangupCall, &ctx);
        assert!(
            cancel.load(Ordering::Relaxed),
            "the worker is told not to offer it"
        );
        assert!(
            sent(&mut commands)
                .iter()
                .any(|command| matches!(command, Command::HangupCall)),
            "and to end it if the offer already went"
        );
        assert!(app.call.is_none(), "the screen goes at once");
        assert!(!app.call_live());
        // Whatever the worker still reports about it is not drawn again.
        app.handle_call_update(outgoing(generation, CallPhase::Dialing));
        assert!(app.call.is_none());
        app.handle_call_update(outgoing(generation, CallPhase::Placing).not_placed());
        assert!(app.call.is_none());
        assert_eq!(app.call_tone(), None);
        // And a new call can be placed straight away.
        let (next, _) = press_call(&mut app, &mut commands, false);
        assert_ne!(next, generation);
        assert_eq!(app.call.as_ref().unwrap().phase, CallPhase::Placing);
    }

    #[test]
    fn hanging_up_a_ringing_call_ends_it_at_once() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut commands) = app(directory.path());
        let ctx = egui::Context::default();
        let (generation, _) = press_call(&mut app, &mut commands, false);
        app.handle_call_update(outgoing(generation, CallPhase::Ringing));
        app.apply(Action::HangupCall, &ctx);
        assert!(app.call.is_none(), "no farewell for our own hang-up");
        assert_eq!(app.call_tone(), None, "the ringback stops");
        let mut ended = outgoing(generation, CallPhase::Ended);
        ended.outcome = Some(CallOutcome::NoAnswer);
        app.handle_call_update(ended);
        assert!(app.call.is_none());
    }

    #[test]
    fn a_call_that_cannot_be_placed_says_so_and_goes() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut commands) = app(directory.path());
        let ctx = egui::Context::default();
        let (generation, _) = press_call(&mut app, &mut commands, false);
        app.handle_call_update(outgoing(generation, CallPhase::Placing).not_placed());
        let call = app.call.clone().unwrap();
        assert_eq!(call.phase, CallPhase::Failed);
        assert_eq!(
            crate::ui::call::status(app.locale, &call),
            "Could not connect".to_owned()
        );
        assert!(!app.call_live(), "nothing is left to hang up");
        assert!(app.call_surface_until.is_some());
        app.call_surface_until = Some(Instant::now() - Duration::from_millis(1));
        app.tick_call(&ctx);
        assert!(app.call.is_none());
    }

    #[test]
    fn a_call_the_worker_never_answers_for_does_not_stay_connecting() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut commands) = app(directory.path());
        let ctx = egui::Context::default();
        let (_, cancel) = press_call(&mut app, &mut commands, false);
        app.call_placed = Some(Instant::now() - PLACING_TIMEOUT);
        app.tick_call(&ctx);
        assert_eq!(app.call.as_ref().unwrap().phase, CallPhase::Failed);
        assert!(cancel.load(Ordering::Relaxed), "and it is not placed late");
    }

    #[test]
    fn a_call_to_us_takes_the_place_of_one_still_being_placed() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut commands) = app(directory.path());
        let (generation, _) = press_call(&mut app, &mut commands, false);
        // The offer reached the worker first, under an older generation (no
        // call is ever given generation 0).
        app.handle_call_update(update(0, CallPhase::Incoming));
        assert_eq!(app.call.as_ref().unwrap().phase, CallPhase::Incoming);
        // The worker refuses the placing call as busy; that is not drawn.
        app.handle_call_update(outgoing(generation, CallPhase::Placing).not_placed());
        assert_eq!(app.call.as_ref().unwrap().phase, CallPhase::Incoming);
    }

    #[test]
    fn a_call_to_us_rings_until_it_is_answered() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _) = app(directory.path());
        app.handle_call_update(update(1, CallPhase::Incoming));
        assert_eq!(app.call_tone(), Some(Tone::Ringtone));
        assert_eq!(
            app.notifications.shown[0].sound,
            NotificationSound::None,
            "the ringtone is the sound, not the notification"
        );
        app.handle_call_update(update(1, CallPhase::Accepted));
        assert_eq!(app.call_tone(), None);
    }

    #[test]
    fn declining_a_call_silences_it_and_takes_it_down_at_once() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut commands) = app(directory.path());
        let ctx = egui::Context::default();
        app.handle_call_update(update(1, CallPhase::Incoming));
        app.apply(Action::DeclineCall, &ctx);
        assert!(
            sent(&mut commands)
                .iter()
                .any(|command| matches!(command, Command::DeclineCall))
        );
        assert!(app.call.is_none());
        assert_eq!(app.call_tone(), None);
        assert_eq!(app.call_notified, None, "its notification goes too");
        app.handle_call_update(ended(1, CallOutcome::Declined));
        assert!(app.call.is_none(), "the worker's own end is not drawn");
    }

    #[test]
    fn a_call_the_caller_gives_up_on_stops_ringing_and_says_missed() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _) = app(directory.path());
        app.handle_call_update(update(1, CallPhase::Incoming));
        let mut missed = update(1, CallPhase::Failed);
        missed.outcome = Some(CallOutcome::Missed);
        app.handle_call_update(missed);
        assert_eq!(app.call_tone(), None);
        assert!(app.call_surface_until.is_some(), "missed, briefly");
    }

    #[test]
    fn with_notification_sounds_off_a_call_shows_without_ringing() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _) = app(directory.path());
        app.settings.message_sound = NotificationSound::None;
        app.handle_call_update(update(1, CallPhase::Incoming));
        assert_eq!(app.notifications.shown.len(), 1, "still announced");
        assert_eq!(app.call_tone(), None);

        let directory = tempfile::tempdir().unwrap();
        let (mut app, _) = self::app(directory.path());
        app.chats[0].muted_until = Some(crate::util::now() + 3600);
        app.handle_call_update(update(1, CallPhase::Incoming));
        assert_eq!(app.call_tone(), None, "a muted chat does not ring");
    }

    #[test]
    fn return_to_call_preserves_identity_duration_and_media_state_across_switches() {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, mut commands) = app(directory.path());
        let ctx = egui::Context::default();
        let started = Instant::now() - Duration::from_secs(42);
        let mut active = update(7, CallPhase::Active);
        active.video = true;
        active.camera_on = true;
        active.muted = true;
        active.speaker_muted = true;
        active.started = Some(started);
        app.handle_call_update(active.clone());
        assert!(!app.call_surface_hidden);

        // Repeated Leave <-> Return cycles keep exact session identity, timing,
        // microphone/speaker/camera state, and send no duplicate commands.
        for cycle in 0..3 {
            app.apply(Action::LeaveCallSurface, &ctx);
            assert!(app.call_surface_hidden, "cycle {cycle}");
            assert!(!app.call_surface_raise, "cycle {cycle}");
            assert!(!app.call_surface_open());
            app.composer_tools_open = true;

            app.apply(Action::ReturnToCall, &ctx);
            assert!(!app.call_surface_hidden, "cycle {cycle}");
            assert!(app.call_surface_raise, "cycle {cycle}");
            assert!(app.call_surface_open());
            assert!(!app.composer_tools_open);
            let current = app.call.as_ref().unwrap();
            assert_eq!(current.generation, 7);
            assert_eq!(current.started, Some(started));
            assert!(current.video && current.camera_on && current.muted && current.speaker_muted);
        }

        // Transitioning video -> voice -> video while away or returned preserves state.
        app.apply(Action::LeaveCallSurface, &ctx);
        let mut voice = active.clone();
        voice.video = false;
        voice.camera_on = false;
        app.handle_call_update(voice);
        app.apply(Action::ReturnToCall, &ctx);
        assert!(!app.call_surface_hidden);
        assert!(!app.call.as_ref().unwrap().video);
        assert_eq!(app.call.as_ref().unwrap().generation, 7);
        assert!(sent(&mut commands).is_empty());

        // Remote hang-up removes active strip banner cleanly.
        app.apply(Action::LeaveCallSurface, &ctx);
        app.handle_call_update(ended(7, CallOutcome::Answered));
        assert!(!app.call_live());
        assert!(!app.call_surface_hidden);
    }
}

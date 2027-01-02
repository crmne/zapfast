//! The worker's side of a 1:1 call: commands, signaling routing, and media events.
//!
//! One call at a time. [`Worker::call`] holds the only one, and every entry point here refuses to
//! start or accept a second while it exists — a double click, a second chat's call button, and a
//! second inbound offer all land on the same refusal.
//!
//! The state the UI renders is never computed here: it comes from the backend. The window draws a
//! call as placing the moment its button is pressed; from there `<preaccept>` says the peer's
//! phone rings, `<accept>` moves an outgoing call out of dialing, the media plane's `RelayAllocated` is what makes a call Active and
//! starts the timer, and a `<reject>`/`<terminate>`/relay loss ends it with the reason the peer
//! gave. Nothing is inferred from the button that was pressed.

use super::*;
use crate::calls::{self, Call, CallUpdate, VideoTick};
use whatsapp_rust::types::call::IncomingCall;
use whatsapp_rust::voip::{CallEvent, KeyframeUrgency};

/// The call this worker owns: its state, and the channels the tasks around it feed.
///
/// Dropped the moment the call reaches a terminal phase, which is what releases the media tasks,
/// the microphone and speaker streams and the camera thread.
pub(super) struct CallRuntime {
    pub(super) call: Call,
    /// Media-plane events, and the signal that the media task finished.
    pub(super) events: async_channel::Receiver<CallRuntimeEvent>,
    /// Video frames for the UI.
    pub(super) frames: Option<async_channel::Receiver<VideoTick>>,
    /// Whether the media-plane watcher was started for this call's handle.
    watching: bool,
    /// The snapshot the UI was last handed, so the periodic check publishes only real changes.
    last: CallUpdate,
}

/// What a call's background tasks report back to the worker loop.
pub(super) enum CallRuntimeEvent {
    /// One event off the call's media plane.
    Media(CallEvent),
    /// The media task is gone: relay disconnect, send failure, or hangup.
    Ended,
    /// A call link's join finished: the call is in, or why it is not.
    LinkJoined(Result<whatsapp_rust::voip::CallHandle, String>),
    /// The call service answered a group call we started: it is out, or why it is not.
    GroupStarted(Result<whatsapp_rust::voip::CallHandle, calls::GroupRefusal>),
}

impl CallRuntime {
    /// A runtime whose media plane is not watched yet: a call that is still ringing has no handle
    /// to watch, and gets one the moment it is placed or answered.
    pub(super) fn new(call: Call, frames: Option<async_channel::Receiver<VideoTick>>) -> Self {
        let (_tx, events) = async_channel::bounded(64);
        let last = call.update();
        Self {
            call,
            events,
            frames,
            watching: false,
            last,
        }
    }

    /// A call link's runtime, whose events are its join's answer until it has a handle to watch.
    fn joining(
        call: Call,
        frames: Option<async_channel::Receiver<VideoTick>>,
        events: async_channel::Receiver<CallRuntimeEvent>,
    ) -> Self {
        let last = call.update();
        Self {
            call,
            events,
            frames,
            watching: false,
            last,
        }
    }

    /// Starts forwarding this call's media events and its media-finished signal, once.
    pub(super) fn watch(&mut self) {
        if self.watching {
            return;
        }
        let Some(handle) = self.call.handle() else {
            return;
        };
        self.watching = true;
        let (tx, events) = async_channel::bounded(64);
        self.events = events;
        // The handle's event queue has one reader, and this is it.
        let Some(mut media) = handle.take_events() else {
            log::warn!("[CALL] the call's events were already taken");
            return;
        };
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    event = media.recv() => match event {
                        Ok(event) => {
                            if tx.send(CallRuntimeEvent::Media(event)).await.is_err() {
                                return;
                            }
                        }
                        Err(_) => {
                            let _ = tx.send(CallRuntimeEvent::Ended).await;
                            return;
                        }
                    },
                    _ = handle.wait_ended() => {
                        let _ = tx.send(CallRuntimeEvent::Ended).await;
                        return;
                    }
                }
            }
        });
    }
}

impl Worker {
    // -----------------------------------------------------------------------
    // Command entry points
    // -----------------------------------------------------------------------

    /// Hands the call screen the microphones, speakers and cameras it can offer, and keeps them:
    /// they are how a device that goes away is named by the description the user saw.
    pub(super) async fn emit_call_devices(&mut self) -> calls::DeviceList {
        let devices = discover_devices().await;
        self.publish_call_devices(devices.clone());
        devices
    }

    /// Stores and publishes a device list, so the pickers and the fallback naming share one
    /// snapshot of the machine.
    pub(super) fn publish_call_devices(&mut self, devices: calls::DeviceList) {
        self.call_devices = devices.clone();
        self.emit(Event::CallDevices(Box::new(devices)));
    }

    /// Re-sends the current call after privacy recovery, since call updates are withheld while the
    /// lock state is unknown.
    ///
    /// Nothing is rediscovered: the last published list is what the picker already had, and the
    /// runtime's own snapshot is what the surface should draw. The chat can finally be judged
    /// private or not, so a call that arrived mid-recovery rings behind the right lock state rather
    /// than being dropped for the whole recovery.
    pub(super) fn replay_call(&mut self) {
        let Some(runtime) = self.call.as_ref() else {
            return;
        };
        let devices = self.call_devices.clone();
        let update = runtime.last.clone();
        self.publish_call_devices(devices);
        self.emit_call(update);
    }

    /// Publishes one call state, and lets the call go once it reaches a terminal phase.
    ///
    /// The UI keeps rendering the snapshot it was handed; what is released here is the media, so a
    /// finished call holds no child process and no task.
    pub(super) fn emit_call(&mut self, update: CallUpdate) {
        let update = self.canonical_call(update);
        let finished = !update.phase.is_live();
        // Remembered so the periodic check can tell a real change from a snapshot it already sent.
        if let Some(runtime) = self.call.as_mut()
            && runtime.call.generation() == update.generation
        {
            runtime.last = update.clone();
        }
        self.emit(Event::Call(Box::new(update.clone())));
        // Only the call this update is about: a call refused before it was placed must not end the
        // one that made it busy.
        if finished
            && self
                .call
                .as_ref()
                .is_some_and(|runtime| runtime.call.generation() == update.generation)
            && let Some(runtime) = self.call.take()
        {
            self.file_finished_call(&runtime.call, &update);
        }
    }

    /// Files a group call's people under the chat ids the rest of the app uses, as every other
    /// `Jid` that reaches the window is: a privacy id becomes the phone number once it is known. Our
    /// own entry on the roster is left out, since the call screen draws the others.
    fn canonical_call(&self, mut update: CallUpdate) -> CallUpdate {
        if let Some(group) = update.group.as_mut() {
            group.caller = group.caller.as_deref().map(|id| self.canonical_str(id));
            for person in &mut group.participants {
                person.id = self.canonical_str(&person.id);
            }
            let me = self.me();
            group.participants.retain(|person| person.id != me);
        }
        update
    }

    /// Ends the call ringing here if its ring lapsed with no word of its end (see
    /// [`calls::Call::ring_lapsed`]), filing it as missed, so it no longer holds the call slot.
    pub(super) fn let_lapsed_ring_go(&mut self) {
        let now = std::time::Instant::now();
        let update = self
            .call
            .as_mut()
            .filter(|runtime| runtime.call.ring_lapsed(now))
            .and_then(|runtime| runtime.call.lapse_ring());
        if let Some(update) = update {
            self.emit_call(update);
        }
    }

    /// Whether a call is already up, which every entry point refuses to double. A ring that lapsed
    /// is let go first: it is not a call, and it must not refuse every one that follows.
    pub(super) fn call_busy(&mut self) -> bool {
        self.let_lapsed_ring_go();
        if self.call.is_some() {
            log::warn!("[CALL] refusing a new call: one is already up");
            return true;
        }
        false
    }

    /// Places the call the window is already showing as placing under `generation`.
    ///
    /// Every way this can stop short of an offer answers the window with that generation failed,
    /// so the screen it drew at once says so and goes instead of waiting on a call that will never
    /// ring. A call hung up while it was still placing (`cancel`) is let go without a word: the
    /// window already took it down, and the peer was never rung.
    pub(super) async fn start_call(
        &mut self,
        chat: ChatId,
        video: bool,
        generation: u64,
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) {
        if crate::model::ChatKind::from_id(&chat) == crate::model::ChatKind::Group {
            if !calls::group_calls_enabled() {
                // The interface offers no button for it; the worker is the boundary all the same.
                log::warn!("[CALL] refusing to start a group call: group calls are off");
                let mut placing = CallUpdate::placing(generation, chat.to_string(), video);
                placing.group = Some(calls::GroupCall::default());
                self.emit_call(placing.not_placed());
                return;
            }
            self.start_group_call(chat, video, generation, cancel).await;
            return;
        }
        let placing = CallUpdate::placing(generation, chat.to_string(), video);
        if self.blocklist.contains(&self.canonical_str(&chat)) {
            self.emit(Event::Error("Unblock this contact to call them.".into()));
            self.emit_call(placing.not_placed());
            return;
        }
        if self.call_busy() {
            self.emit_call(placing.not_placed());
            return;
        }
        if !callable_chat(&chat) {
            log::warn!("[CALL] refusing a call to a chat that is neither a person nor a group");
            self.emit(Event::Error(
                crate::i18n::gettext(self.locale, "Calls are one to one only").into_owned(),
            ));
            self.emit_call(placing.not_placed());
            return;
        }
        let Some(client) = self.client.clone() else {
            log::warn!("[CALL] cannot start a call: WhatsApp is not connected");
            self.emit(Event::Error(
                crate::i18n::gettext(self.locale, "ZapFast is not connected to WhatsApp")
                    .into_owned(),
            ));
            self.emit_call(placing.not_placed());
            return;
        };
        // A call opens on the devices picked in Settings, else the system's defaults; the call
        // screen's pickers move it to others while it runs.
        let devices = self.emit_call_devices().await;
        let resolved = self.preferred_call_devices(&devices, video);
        let lost = resolved.lost_devices;
        let placed = Call::place(
            &client,
            generation,
            chat.to_string(),
            video,
            resolved.microphone,
            resolved.speaker,
            resolved.camera,
            &cancel,
        )
        .await;
        match placed {
            Ok((mut call, frames)) => {
                call.set_lost_devices(lost);
                let mut runtime = CallRuntime::new(call, frames);
                runtime.watch();
                let update = runtime.call.update();
                self.call = Some(runtime);
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    // Hung up while the offer was on its way: it is ended with the peer at once,
                    // and filed like any call nobody answered.
                    log::info!("[CALL] the call was hung up while it was being placed");
                    self.hangup_call().await;
                } else {
                    self.emit_call(update);
                }
            }
            Err(error) if error.is::<calls::Cancelled>() => {
                log::info!("[CALL] {error}");
                self.emit_call(placing.not_placed());
            }
            Err(error) => {
                log::error!("[CALL] could not start the call: {error}");
                self.emit(Event::Error(
                    crate::i18n::gettext(self.locale, "The call could not be started: {error}")
                        .replace("{error}", &error.to_string()),
                ));
                self.emit_call(placing.not_placed());
            }
        }
    }

    /// Starts a call in the group `chat`, which the window is already showing as placing under
    /// `generation`, the way [`Worker::start_call`] places a 1:1 call.
    ///
    /// The offer runs on a task of its own (the library waits for the call service's answer and
    /// the relay before it hands the call back), and its answer comes back as
    /// [`CallRuntimeEvent::GroupStarted`]. Until then the call reads as calling.
    async fn start_group_call(
        &mut self,
        chat: ChatId,
        video: bool,
        generation: u64,
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) {
        let mut placing = CallUpdate::placing(generation, chat.to_string(), video);
        placing.group = Some(calls::GroupCall::default());
        if self.call_busy() {
            self.emit_call(placing.not_placed());
            return;
        }
        let Some(client) = self.client.clone() else {
            log::warn!("[CALL] cannot start a call: WhatsApp is not connected");
            self.emit(Event::Error(
                crate::i18n::gettext(self.locale, "ZapFast is not connected to WhatsApp")
                    .into_owned(),
            ));
            self.emit_call(placing.not_placed());
            return;
        };
        let devices = self.emit_call_devices().await;
        let resolved = self.preferred_call_devices(&devices, video);
        let (done, answers) = async_channel::bounded(1);
        let placed = Call::place_group(
            &client,
            generation,
            chat.to_string(),
            video,
            resolved,
            &cancel,
            done,
        )
        .await;
        match placed {
            Ok((call, frames)) => {
                let (tx, events) = async_channel::bounded(1);
                // The call service's answer, as the runtime's first event.
                tokio::spawn(async move {
                    if let Ok(answer) = answers.recv().await {
                        let _ = tx.send(CallRuntimeEvent::GroupStarted(answer)).await;
                    }
                });
                let runtime = CallRuntime::joining(call, frames, events);
                let update = runtime.call.update();
                self.call = Some(runtime);
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    log::info!("[CALL] the call was hung up while it was being placed");
                    self.hangup_call().await;
                } else {
                    self.emit_call(update);
                }
            }
            Err(error) if error.is::<calls::Cancelled>() => {
                log::info!("[CALL] {error}");
                self.emit_call(placing.not_placed());
            }
            Err(error) => {
                log::error!("[CALL] could not start the group call: {error}");
                self.emit(Event::Error(
                    crate::i18n::gettext(self.locale, "The call could not be started: {error}")
                        .replace("{error}", &error.to_string()),
                ));
                self.emit_call(placing.not_placed());
            }
        }
    }

    /// Joins a call link the window is already showing as placing under `generation`.
    ///
    /// The join itself runs on a task of its own (the call service may hold us in its waiting
    /// room), and its answer comes back as [`CallRuntimeEvent::LinkJoined`]. A call link belongs
    /// to no chat, so it is drawn under its roster and filed nowhere.
    pub(super) async fn join_call_link(
        &mut self,
        token: String,
        video: bool,
        generation: u64,
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) {
        let mut placing = CallUpdate::placing(generation, String::new(), video);
        placing.group = Some(calls::GroupCall {
            link: true,
            ..calls::GroupCall::default()
        });
        if !calls::group_calls_enabled() {
            log::warn!("[CALL] not joining a call link: group calls are off");
            self.emit(Event::Error(calls::CALL_LINKS_OFF.to_owned()));
            self.emit_call(placing.not_placed());
            return;
        }
        if self.call_busy() {
            self.emit_call(placing.not_placed());
            return;
        }
        let Some(client) = self.client.clone() else {
            log::warn!("[CALL] cannot join a call link: WhatsApp is not connected");
            self.emit(Event::Error(
                crate::i18n::gettext(self.locale, "ZapFast is not connected to WhatsApp")
                    .into_owned(),
            ));
            self.emit_call(placing.not_placed());
            return;
        };
        let devices = self.emit_call_devices().await;
        let resolved = self.preferred_call_devices(&devices, video);
        let (done, answers) = async_channel::bounded(1);
        let joined =
            Call::join_link(&client, generation, token, video, resolved, &cancel, done).await;
        match joined {
            Ok((call, frames)) => {
                let (tx, events) = async_channel::bounded(1);
                // The join's answer, as the runtime's first event.
                tokio::spawn(async move {
                    if let Ok(answer) = answers.recv().await {
                        let _ = tx.send(CallRuntimeEvent::LinkJoined(answer)).await;
                    }
                });
                let runtime = CallRuntime::joining(call, frames, events);
                let update = runtime.call.update();
                self.call = Some(runtime);
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    self.hangup_call().await;
                } else {
                    self.emit_call(update);
                }
            }
            Err(error) if error.is::<calls::Cancelled>() => {
                self.emit_call(placing.not_placed());
            }
            Err(error) => {
                log::error!("[CALL] could not join the call link: {error}");
                self.emit(Event::Error(
                    crate::i18n::gettext(self.locale, "The call link could not be joined: {error}")
                        .replace("{error}", &error.to_string()),
                ));
                self.emit_call(placing.not_placed());
            }
        }
    }

    pub(super) async fn answer_call(&mut self) {
        // A second Accept that arrived while the first was being answered finds the offer already
        // spent. The call it names is the one just picked up, so it is not ours to fail.
        if self
            .call
            .as_ref()
            .is_some_and(|runtime| !runtime.call.answerable())
        {
            log::info!("[CALL] ignoring an answer for a call that is no longer ringing");
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let update = match self.call.as_mut() {
            Some(runtime) => {
                // Whatever the user picked while the phone was ringing is what the media binds to,
                // checked against the machine so one that vanished falls back rather than opening a
                // stream that can never deliver.
                let (microphone, speaker, camera) = runtime.call.selections();
                let mut resolved = answered_devices(
                    &discover_devices().await,
                    (microphone, speaker, camera),
                    runtime.call.is_video(),
                );
                self.preferred_devices.name_lost(&mut resolved.lost_devices);
                let answered = runtime
                    .call
                    .answer(
                        &client,
                        resolved.microphone,
                        resolved.speaker,
                        resolved.camera,
                    )
                    .await;
                match answered {
                    Ok(frames) => {
                        if frames.is_some() {
                            runtime.frames = frames;
                        }
                        runtime.call.set_lost_devices(resolved.lost_devices);
                        runtime.watch();
                        Some(runtime.call.update())
                    }
                    Err(error) => {
                        log::error!("[CALL] could not answer the call: {error}");
                        let update = runtime.call.abandon(&client).await;
                        self.emit(Event::Error(
                            crate::i18n::gettext(
                                self.locale,
                                "The call could not be answered: {error}",
                            )
                            .replace("{error}", &error.to_string()),
                        ));
                        Some(update)
                    }
                }
            }
            None => None,
        };
        if let Some(update) = update {
            self.emit_call(update);
        }
    }

    pub(super) async fn decline_call(&mut self) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let update = match self.call.as_mut() {
            Some(runtime) => match runtime.call.decline(&client).await {
                Ok(()) => Some(runtime.call.update()),
                Err(error) => {
                    log::error!("[CALL] could not decline the call: {error}");
                    return;
                }
            },
            None => None,
        };
        if let Some(update) = update {
            self.emit_call(update);
        }
    }

    pub(super) async fn hangup_call(&mut self) {
        let client = self.client.clone();
        let update = match self.call.as_mut() {
            Some(runtime) => Some(runtime.call.hangup(client.as_ref()).await),
            None => None,
        };
        if let Some(update) = update {
            self.emit_call(update);
        }
    }

    pub(super) async fn set_call_muted(&mut self, muted: bool) {
        let update = match self.call.as_mut() {
            Some(runtime) => runtime.call.set_muted(muted).await,
            None => None,
        };
        if let Some(update) = update {
            self.emit_call(update);
        }
    }

    pub(super) async fn set_call_camera(&mut self, on: bool) {
        let outcome = match self.call.as_mut() {
            Some(runtime) => {
                if on && !runtime.call.is_video() {
                    // A voice call: ask the peer for video, or answer the peer who asked, and start
                    // draining the frames it brings, from the camera picked on the call screen or
                    // in Settings, else the first camera the machine reports.
                    // The one picked on the call screen while it was a voice call comes first.
                    let picked = runtime
                        .call
                        .selections()
                        .2
                        .or_else(|| self.preferred_devices.camera.clone());
                    let mut lost = calls::lost_camera(&self.call_devices, picked.as_deref());
                    self.preferred_devices.name_lost(lost.as_mut_slice());
                    let camera = calls::default_camera(&self.call_devices, picked);
                    if let Some(lost) = lost {
                        runtime.call.note_lost_device(lost);
                    }
                    match runtime.call.upgrade_to_video(camera).await {
                        Ok(frames) => {
                            if frames.is_some() {
                                runtime.frames = frames;
                            }
                            Ok(runtime.call.update())
                        }
                        Err(error) => Err(error),
                    }
                } else {
                    runtime.call.set_camera(on).await
                }
            }
            None => return,
        };
        match outcome {
            Ok(update) => self.emit_call(update),
            Err(error) => {
                log::error!("[CALL] the camera could not be toggled: {error}");
                self.emit(Event::Error(error.to_string()));
            }
        }
    }

    /// The devices a call starts on: those picked in Settings, checked against what the machine
    /// has, so one that is unplugged falls back to the default and the call screen says so. A
    /// voice call takes no camera.
    fn preferred_call_devices(
        &self,
        devices: &calls::DeviceList,
        video: bool,
    ) -> calls::ResolvedDevices {
        preferred_call_devices(devices, &self.preferred_devices, video)
    }

    pub(super) fn set_call_microphone(&mut self, device: Option<String>) {
        let update = self
            .call
            .as_mut()
            .map(|runtime| runtime.call.set_microphone(device));
        if let Some(update) = update {
            self.emit_call(update);
        }
    }

    pub(super) fn set_call_speaker_muted(&mut self, muted: bool) {
        let update = self
            .call
            .as_mut()
            .map(|runtime| runtime.call.set_speaker_muted(muted));
        if let Some(update) = update {
            self.emit_call(update);
        }
    }

    pub(super) fn set_call_speaker(&mut self, device: Option<String>) {
        let update = self
            .call
            .as_mut()
            .map(|runtime| runtime.call.set_speaker(device));
        if let Some(update) = update {
            self.emit_call(update);
        }
    }

    pub(super) async fn set_call_camera_device(&mut self, device: Option<String>) {
        // `None` is the picker's "First camera": a camera has no system default, so it is read as
        // the first camera the machine reports, the same reading a call's startup applies.
        let device = calls::default_camera(&self.call_devices, device);
        let outcome = match self.call.as_mut() {
            Some(runtime) => Some(runtime.call.set_camera_device(device).await),
            None => None,
        };
        match outcome {
            Some(Ok(update)) => self.emit_call(update),
            Some(Err(error)) => {
                log::error!("[CALL] the camera could not be switched: {error}");
                self.emit(Event::Error(error.to_string()));
            }
            None => {}
        }
    }

    // -----------------------------------------------------------------------
    // Backend events
    // -----------------------------------------------------------------------

    /// One event from the current call's media plane.
    pub(super) fn call_runtime(&mut self, event: CallRuntimeEvent) {
        let mut refused = None;
        let mut group_refused = None;
        let update = match self.call.as_mut() {
            Some(runtime) => match event {
                CallRuntimeEvent::LinkJoined(joined) => {
                    refused = joined.as_ref().err().cloned();
                    let update = runtime.call.link_joined(joined);
                    runtime.watch();
                    update
                }
                CallRuntimeEvent::GroupStarted(started) => {
                    let live = runtime.call.phase().is_live();
                    group_refused = started.as_ref().err().filter(|_| live).cloned();
                    let update = runtime.call.group_started(started);
                    runtime.watch();
                    update
                }
                CallRuntimeEvent::Ended => runtime.call.media_ended(),
                CallRuntimeEvent::Media(media) => {
                    if matches!(media, CallEvent::RelayAllocated)
                        && runtime.call.is_video()
                        && let Some(handle) = runtime.call.handle()
                    {
                        // A decoder cannot start on a delta frame, so ask for an IDR at once.
                        handle.request_peer_keyframe(KeyframeUrgency::Immediate);
                    }
                    runtime.call.media(&media)
                }
            },
            None => None,
        };
        if let Some(error) = refused {
            self.emit(Event::Error(
                crate::i18n::gettext(self.locale, "The call link could not be joined: {error}")
                    .replace("{error}", &error.to_string()),
            ));
        }
        if let Some(refusal) = group_refused {
            self.emit(Event::Error(group_refusal_text(self.locale, &refusal)));
        }
        if let Some(update) = update {
            self.emit_call(update);
        }
    }

    /// One video frame from the current call, straight to the UI.
    pub(super) fn call_frame(&mut self, tick: VideoTick) {
        match tick {
            VideoTick::Lost => {
                if let Some(handle) = self.call.as_ref().and_then(|runtime| runtime.call.handle()) {
                    handle.request_peer_keyframe(KeyframeUrgency::Coalesced);
                }
            }
            VideoTick::Local(image) => {
                self.emit(Event::CallVideo {
                    local: Some(image),
                    remote: None,
                    from: None,
                });
            }
            VideoTick::RemoteFrom { sender, image } => {
                // A group member's picture, for their own tile, under the id their tile has.
                let Some((id, first)) = self
                    .call
                    .as_mut()
                    .and_then(|runtime| runtime.call.group_picture(&sender))
                else {
                    return;
                };
                self.emit(Event::CallVideo {
                    local: None,
                    remote: Some(image),
                    from: Some(self.canonical_str(&id)),
                });
                // Their tile turns from their photo to their picture.
                if first && let Some(runtime) = self.call.as_ref() {
                    let update = self.canonical_call(runtime.call.update());
                    self.emit(Event::Call(Box::new(update)));
                }
            }
            VideoTick::Remote(image) => {
                let first = self
                    .call
                    .as_mut()
                    .is_some_and(|runtime| runtime.call.saw_remote_video());
                // The flag is what the UI gates the picture on, so a frame that arrives after the
                // peer said their video stopped is not drawn: it is a picture of a stream that has
                // ended, and showing it would contradict the state the peer just sent.
                let still_sending = self
                    .call
                    .as_ref()
                    .is_none_or(|runtime| runtime.call.peer_video_visible());
                if still_sending {
                    self.emit(Event::CallVideo {
                        local: None,
                        remote: Some(image),
                        from: None,
                    });
                }
                if first && let Some(runtime) = self.call.as_ref() {
                    let update = self.canonical_call(runtime.call.update());
                    self.emit(Event::Call(Box::new(update)));
                }
            }
        }
    }

    /// Routes one inbound `<call>` stanza: either it belongs to the call we own, or it is a new
    /// offer that should ring.
    ///
    /// This is where an outgoing call learns it was answered, rejected, or ended, so the phase the
    /// UI shows is the peer's, not the dialer's.
    pub(super) async fn call_signaling(&mut self, incoming: &IncomingCall) {
        let action = &incoming.action;
        let mine = self
            .call
            .as_ref()
            .is_some_and(|runtime| runtime.call.call_id() == action.call_id());
        if mine {
            let update = self
                .call
                .as_mut()
                .and_then(|runtime| runtime.call.signaling(action));
            if let Some(update) = update {
                self.emit_call(update);
            }
            return;
        }
        if let Some(index) = self.phone_only_call(action.call_id()) {
            if let Some(update) = self.phone_only_calls[index].signaling(action) {
                self.phone_only_changed(index, update);
            }
            return;
        }
        if !calls::is_offer(action) {
            // The end of a call that never rang here, such as one that came while ZapFast was
            // closed. whatsapp-rust has no `CallEndedElsewhere` for it: only this stanza says
            // that another device took the call.
            if let (Some(outcome), Some(at)) = (calls::ended_elsewhere(action), incoming.timestamp)
            {
                self.elsewhere_call_entry(&incoming.from, action.call_id(), at.as_secs(), outcome);
            }
            return;
        }
        // An offer for a call this account started on another device is not a call to answer here:
        // starting a group call on the phone and inviting someone must not ring the laptop (#1163).
        // An invitation someone else started names them as its creator and still rings below.
        if self.is_me(&self.canonical(action.call_creator())) {
            log::info!(
                "[CALL] ignoring an offer for a call this account started call_id={} group={}",
                action.call_id(),
                calls::offer_is_group(incoming)
            );
            return;
        }
        // A group call this device cannot join yet rings on the phone alone. Nothing goes back to
        // WhatsApp, not even while another call is up here, since a refusal could stop the phone
        // ringing; the window only says who is calling and to answer there.
        let group = calls::offer_is_group(incoming);
        if group && !calls::group_calls_enabled() {
            self.ring_on_phone_only(incoming);
            return;
        }
        if self.call_busy() {
            // Refuse it to the caller rather than dropping it. An offer that is only dropped leaves
            // the other side ringing until its own protocol timeout, believing this device might
            // still answer; a real `<reject>` ends it there and then. The call that is already up
            // is untouched: this is the second offer's own call id being refused, not ours.
            match self.client.as_ref() {
                Some(client) => match client.voip().reject(incoming).await {
                    Ok(()) => log::info!(
                        "[CALL] refused a second offer while one is up call_id={}",
                        action.call_id()
                    ),
                    Err(error) => {
                        log::warn!("[CALL] a second offer could not be refused: {error}")
                    }
                },
                None => log::warn!("[CALL] no client to refuse a second offer with"),
            }
            return;
        }
        let chat = self.offer_chat(incoming, group);
        // A broadcast or newsletter offer never reaches the call surface, and neither does a
        // group's offer that names something other than a group. The worker is the boundary: such
        // an offer is refused here rather than rung, so no call is created and no history entry is
        // written.
        //
        // Refuse it to the caller instead of only dropping it: a dropped offer leaves the other
        // side ringing until its own protocol timeout, believing this device might still answer,
        // while a real `<reject>` ends it there and then.
        if !rings_in(&chat, group) {
            match self.client.as_ref() {
                Some(client) => match client.voip().reject(incoming).await {
                    Ok(()) => log::warn!(
                        "[CALL] refused an incoming offer from a chat that cannot be called group={group}"
                    ),
                    Err(error) => {
                        log::warn!("[CALL] a non-direct offer could not be refused: {error}")
                    }
                },
                None => log::warn!("[CALL] no client to refuse a non-direct offer with"),
            }
            return;
        }
        let video = calls::offer_is_video(action);
        let mut call = Call::ringing(chat, Box::new(incoming.clone()), video);
        call.prefer_devices(&self.preferred_devices);
        let update = call.update();
        self.call = Some(CallRuntime::new(call, None));
        self.emit_call_devices().await;
        self.emit_call(update);
    }

    /// The chat an offer rings in. A group call rings under its group, as WhatsApp files it; a
    /// call among several people with no group behind it rings under the person who started it.
    /// Either way the roster the offer carried says who else is on it.
    fn offer_chat(&self, incoming: &IncomingCall, group: bool) -> ChatId {
        match calls::offer_group(incoming) {
            Some(jid) => self.canonical(&jid),
            None if group => self.canonical(&incoming.action.call_creator().to_non_ad()),
            None => self.canonical(&incoming.from),
        }
    }

    /// Keeps a group call's offer that only the phone can answer while group calls are off, and
    /// tells the window, which says who is calling and to answer on the phone. The call is not
    /// this worker's call: it takes no devices, never rings here, and leaves the worker free for
    /// another. It is filed in its group as it ends, as a call that rang here would be.
    fn ring_on_phone_only(&mut self, incoming: &IncomingCall) {
        let chat = self.offer_chat(incoming, true);
        // An offer naming something other than a group is no group's call to tell anyone about.
        if !rings_in(&chat, true) {
            log::warn!("[CALL] ignored a group offer from a chat that cannot be called");
            return;
        }
        let video = calls::offer_is_video(&incoming.action);
        let call = Call::ringing(chat, Box::new(incoming.clone()), video);
        log::info!(
            "[CALL] a group call rings on the phone only, group calls are off call_id={}",
            call.call_id()
        );
        let update = self.canonical_call(call.update());
        if self.phone_only_calls.len() >= MAX_PHONE_ONLY_CALLS {
            self.phone_only_calls.remove(0);
        }
        self.phone_only_calls.push(call);
        self.emit(Event::PhoneOnlyCall(Box::new(update)));
    }

    /// Where the call `call_id` is among the group calls ringing on the phone only.
    fn phone_only_call(&self, call_id: &str) -> Option<usize> {
        self.phone_only_calls
            .iter()
            .position(|call| call.call_id() == call_id)
    }

    /// A group call ringing on the phone only moved on: once it is over it is filed in its group
    /// and the window takes back its word about it.
    fn phone_only_changed(&mut self, index: usize, update: CallUpdate) {
        if update.phase.is_live() {
            return;
        }
        let call = self.phone_only_calls.remove(index);
        let update = self.canonical_call(update);
        self.file_finished_call(&call, &update);
        self.emit(Event::PhoneOnlyCall(Box::new(update)));
    }

    /// A call we were ringing for was resolved on another of the account's devices (`elsewhere`
    /// says how), or the caller gave up before anyone answered (`None`).
    ///
    /// Returns whether the call was this worker's own, which files its entry as it ends.
    pub(super) fn call_resolved(
        &mut self,
        call_id: &str,
        elsewhere: Option<calls::CallOutcome>,
    ) -> bool {
        let mut mine = false;
        let update = match self.call.as_mut() {
            Some(runtime) if runtime.call.call_id() == call_id => {
                mine = true;
                runtime.call.resolved_elsewhere(elsewhere)
            }
            _ => None,
        };
        if let Some(update) = update {
            self.emit_call(update);
        }
        if let Some(index) = self.phone_only_call(call_id) {
            mine = true;
            if let Some(update) = self.phone_only_calls[index].resolved_elsewhere(elsewhere) {
                self.phone_only_changed(index, update);
            }
        }
        mine
    }

    /// Releases the call on the way out, so quitting leaves no child process or task behind.
    pub(super) async fn shutdown_call(&mut self) {
        if let Some(mut runtime) = self.call.take() {
            let update = runtime.call.hangup(self.client.as_ref()).await;
            let update = self.canonical_call(update);
            // The window lets the call go as it lets any other finished one.
            self.emit(Event::Call(Box::new(update.clone())));
            self.file_finished_call(&runtime.call, &update);
        }
    }

    /// Keeps a live call's picture of the machine honest.
    ///
    /// A device the user picked can disappear mid-call — a Bluetooth headset switching off, a camera
    /// unplugged, a sound card taken over by another app — and nothing here ends the call over it.
    /// The stream behind it is rebound to the system default, a camera that stopped is stopped for
    /// the peer as well, and the snapshot carries the reason, so the picker stops claiming a device
    /// that is not there.
    ///
    /// The fresh list is also published when it changed, so a device that came or went shows up in
    /// the pickers without anyone pressing anything.
    pub(super) async fn reconcile_call(&mut self) {
        // A ring whose end never arrived goes on the heartbeat too, so its surface does not stay up.
        self.let_lapsed_ring_go();
        if self
            .call
            .as_ref()
            .is_none_or(|runtime| !runtime.call.phase().is_live())
        {
            return;
        }
        // Once per heartbeat, the engine's own counters for this call. A call that is up but carrying
        // no audio is otherwise indistinguishable in a bug report from one where nobody spoke, and
        // these numbers are what tell the two apart.
        if let Some(runtime) = self.call.as_mut() {
            runtime.call.check_video_queue();
            runtime.call.budget_video_fec();
            runtime.call.log_media_stats();
        }
        // Discovery opens every audio device and asks every camera to name itself, so it runs on a
        // blocking thread rather than on the worker's async loop: a slow device must not hold up
        // message handling or the call's own events.
        let devices = discover_devices().await;
        // Read before the fresh list replaces it: a device that just went away is still named in
        // here by the description the user saw.
        let known = self.call_devices.clone();
        if devices != known {
            self.call_devices = devices.clone();
            self.emit(Event::CallDevices(Box::new(devices.clone())));
        }
        let mut lost = Vec::new();
        if let Some(runtime) = self.call.as_mut() {
            lost.extend(runtime.call.take_stream_fallbacks());
            lost.extend(runtime.call.verify_devices(&devices).await);
            if runtime.call.camera_stalled()
                && let Err(error) = runtime.call.set_camera(false).await
            {
                log::warn!("[CALL] the peer was not told the camera stopped: {error}");
            }
        }
        if !lost.is_empty() {
            // Worded by the call screen, which knows the reader's language; the log says it plainly.
            let lost: Vec<calls::LostDevice> = lost
                .into_iter()
                .map(|(kind, id)| {
                    let name = calls::device_name(&known, kind, &id);
                    log::warn!("[CALL] {kind:?} \"{name}\" is not available any more");
                    calls::LostDevice { kind, name }
                })
                .collect();
            if let Some(runtime) = self.call.as_mut() {
                runtime.call.set_lost_devices(lost);
            }
        }
        // Compared against the snapshot the UI was handed, so a camera that stopped on its own or a
        // mute another device set reaches the screen even though no user pressed anything.
        let current = self
            .call
            .as_ref()
            .map(|runtime| self.canonical_call(runtime.call.update()));
        let changed = self
            .call
            .as_mut()
            .zip(current)
            .and_then(|(runtime, current)| {
                let changed = current != runtime.last;
                runtime.last = current.clone();
                changed.then_some(current)
            });
        if let Some(update) = changed {
            self.emit_call(update);
        }
    }
}

/// How many group calls ringing on the phone only are kept at once. A call the phone never says
/// the end of is let go once this many newer ones have come.
const MAX_PHONE_ONLY_CALLS: usize = 4;

/// A call to file among a chat's messages.
pub(super) struct CallEntry {
    pub chat: ChatId,
    /// Who placed a call we did not: the chat itself for a one-to-one call, the member who rang
    /// for a group's. `None` reads as the chat.
    pub caller: Option<String>,
    pub call_id: String,
    pub from_me: bool,
    pub timestamp: i64,
    pub video: bool,
    pub status: calls::CallOutcome,
    pub duration: u64,
    pub group: bool,
    /// How many people were on a group call, this account included; `None` when the entry's
    /// record does not name who took part.
    pub participants: Option<u32>,
}

impl Worker {
    /// Files a call among its chat's messages, as WhatsApp shows calls, unless
    /// the chat already has an entry for it (the phone's own call-log
    /// message). The entry is local: an id of ZapFast's own, never sent, never
    /// unread.
    pub(super) fn file_call_entry(&mut self, entry: CallEntry) {
        self.file_call_entry_with_source(entry, false);
    }

    fn file_call_entry_with_source(&mut self, entry: CallEntry, backfill: bool) {
        if entry.chat.is_empty() || entry.call_id.is_empty() || entry.timestamp <= 0 {
            return;
        }
        // Nobody calls themselves: a person's call under our own chat
        // named us for the other side.
        if !entry.group && self.is_me(&entry.chat) {
            log::debug!("[CALL] not filing a call under our own chat");
            return;
        }
        let id = format!("{}{}", crate::model::CALL_ENTRY_PREFIX, entry.call_id);
        if self.settle_group_call_entry(&entry, &id) {
            return;
        }
        // The call log also lists calls from before a chat was deleted, on the
        // phone or here: filing one would bring the chat back (#896).
        // A group's call has left its caller's own chat by now all the same.
        if self.predates_removal(&entry.chat, entry.timestamp) {
            log::debug!("[CALL] not filing a call from before its chat was deleted");
            // Its notice may still come, naming only who rang.
            if entry.group
                && let Err(error) = self.archive.remember_unfiled_group_call(&entry.chat, &id)
            {
                log::warn!("[CALL] a deleted group's call may be listed as its caller's: {error}");
            }
            return;
        }
        match self.archive.call_entry_near(
            &entry.chat,
            entry.timestamp,
            entry.from_me,
            &id,
            backfill,
        ) {
            Ok(true) => return,
            Ok(false) => {}
            Err(error) => {
                log::warn!("[CALL] the chat's call entries could not be read: {error}");
                return;
            }
        }
        let link = entry.chat == crate::model::CALL_LINK_CHAT;
        if !link {
            self.ensure_chat(&entry.chat, None);
        }
        let sender = if entry.from_me {
            self.me()
        } else {
            entry.caller.clone().unwrap_or_else(|| entry.chat.clone())
        };
        let message = Message {
            id,
            chat: entry.chat.clone(),
            sender,
            sender_name: None,
            from_me: entry.from_me,
            timestamp: entry.timestamp,
            history_order: None,
            content: Content::Call {
                video: entry.video,
                status: entry.status,
                duration: entry.duration,
                group: entry.group,
                participants: entry.participants,
            },
            status: Delivery::None,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        };
        // An entry the call already has takes this one's time with the rest: a call first heard
        // of as it ended was filed at its end.
        if let Err(error) = self
            .archive
            .insert_with_call_log_state(&message, None, backfill)
            .and_then(|()| {
                self.archive.restamp(
                    &message.chat,
                    &message.id,
                    message.from_me,
                    message.timestamp,
                )
            })
        {
            log::warn!("[CALL] a call entry could not be filed: {error}");
            return;
        }
        if link {
            // No chat shows it: the Calls page is where it goes.
            self.emit_call_log();
            return;
        }
        self.emit(Event::Messages {
            chat: entry.chat.clone(),
            messages: vec![message],
            older: false,
            complete: false,
        });
        self.emit_chat(&entry.chat);
    }

    /// Keeps a group's call out of its caller's own chat. A missed call's
    /// notice names only who rang, so it is filed as that person's call; the
    /// phone's call log names the group for the same call id (#1471). The
    /// group's entry takes the notice back, whichever comes first. Whether
    /// `entry` is such a notice for a call its group already has, or had
    /// before the call or the group was deleted.
    fn settle_group_call_entry(&mut self, entry: &CallEntry, id: &str) -> bool {
        let elsewhere = match self.archive.call_entry_elsewhere(id, &entry.chat) {
            Ok(elsewhere) => elsewhere,
            Err(error) => {
                log::warn!("[CALL] the call's other entries could not be read: {error}");
                return false;
            }
        };
        if !entry.group {
            return elsewhere.iter().any(|(_, group)| *group)
                || self.archive.group_call_removed(id).unwrap_or_else(|error| {
                    log::warn!("[CALL] the deleted group calls could not be read: {error}");
                    false
                });
        }
        let mut moved = false;
        for (chat, _) in elsewhere.into_iter().filter(|(_, group)| !group) {
            if let Err(error) = self.archive.keep_call_cleared(id, &chat, &entry.chat) {
                log::warn!("[CALL] a cleared call may be listed again: {error}");
            }
            match self.archive.delete_message(&chat, id) {
                Ok(_) => {
                    self.emit(Event::MessageDeleted {
                        chat: chat.clone(),
                        id: id.to_owned(),
                    });
                    self.emit_chat(&chat);
                    moved = true;
                }
                Err(error) => log::warn!("[CALL] a group call's notice stays: {error}"),
            }
        }
        // The Calls page may be open, and a deleted group's entry is not filed.
        if moved {
            self.emit_call_log();
        }
        false
    }

    /// Removes the call entries earlier versions filed under our own chat,
    /// where a call log record that listed us beside the person called put
    /// them (#919). Nobody calls themselves, so none of them belongs there;
    /// the phone's own call-log messages are left alone.
    pub(super) fn drop_own_chat_calls(&mut self) {
        let Some(me) = self.me_pn.clone().or_else(|| self.me_lid.clone()) else {
            return;
        };
        let chat = self.canonical_str(&me);
        let ids = match self.archive.local_call_entries(&chat) {
            Ok(ids) => ids,
            Err(error) => {
                log::warn!("[CALL] our own chat's call entries could not be read: {error}");
                return;
            }
        };
        if ids.is_empty() {
            return;
        }
        log::info!(
            "[CALL] removing {} call entries from our own chat",
            ids.len()
        );
        for id in ids {
            match self.archive.delete_message(&chat, &id) {
                Ok(_) => self.emit(Event::MessageDeleted {
                    chat: chat.clone(),
                    id,
                }),
                Err(error) => log::warn!("[CALL] a call entry in our own chat stays: {error}"),
            }
        }
        self.emit_chat(&chat);
    }

    /// Removes ZapFast's own entries for a call once the phone's own message
    /// for it is filed, so the chat shows the call once.
    pub(super) fn retire_local_call_twins(&mut self, message: &Message) {
        if !matches!(message.content, Content::Call { .. })
            || message.id.starts_with(crate::model::CALL_ENTRY_PREFIX)
        {
            return;
        }
        let twins = match self.archive.local_call_twins(
            &message.chat,
            message.timestamp,
            message.from_me,
            &message.id,
        ) {
            Ok(twins) => twins,
            Err(error) => {
                log::warn!("[CALL] the chat's call entries could not be read: {error}");
                return;
            }
        };
        for id in twins {
            match self.archive.delete_message(&message.chat, &id) {
                Ok(_) => self.emit(Event::MessageDeleted {
                    chat: message.chat.clone(),
                    id,
                }),
                Err(error) => log::warn!("[CALL] a duplicate call entry stays: {error}"),
            }
        }
    }

    /// Files a call this worker took part in once it is over.
    fn file_finished_call(&mut self, call: &Call, update: &CallUpdate) {
        let Some(status) = update.outcome else {
            return;
        };
        // A call joined through a link belongs to no chat, and is filed under
        // the id kept for such calls.
        let link = update.group.as_ref().is_some_and(|group| group.link);
        // Everyone the call service's roster reported as on the call, minus our own entry, plus
        // this account when its own outcome says it was there: the service lists our entry on a
        // call we started, and a call that only rang here must not put us on it.
        let participants = call.group_people().and_then(|people| {
            let me = self.me();
            // The archive's canonical id is what tells one person from another: a participant
            // named once by privacy id and once by phone number is counted once.
            let mut others: Vec<String> = people
                .iter()
                .map(|id| self.canonical_str(id.as_str()))
                .filter(|id| *id != me)
                .collect();
            others.sort_unstable();
            others.dedup();
            // A call cut off before it was up never put this account on it, whatever the
            // service calls the outcome.
            let was_up = update.started.is_some();
            let on_call = account_was_on_call(status)
                && (status != calls::CallOutcome::ConnectionLost || was_up);
            let count = others.len() as u32 + u32::from(on_call);
            (count > 0).then_some(count)
        });
        self.file_call_entry(CallEntry {
            chat: if link {
                crate::model::CALL_LINK_CHAT.to_owned()
            } else {
                update.chat.clone()
            },
            caller: update.group.as_ref().and_then(|group| group.caller.clone()),
            call_id: call.call_id().to_owned(),
            from_me: update.direction == crate::model::CallDirection::Outgoing,
            timestamp: call.began(),
            video: call.carried_video(),
            status,
            duration: update
                .started
                .map_or(0, |started| started.elapsed().as_secs()),
            group: call.is_group(),
            participants,
        });
    }

    /// Files a call the phone reports as missed while this device was away.
    pub(super) fn missed_call_entry(&mut self, call: &whatsapp_rust::types::call::MissedCall) {
        // A group call's notice can come from the call service itself (`@call`), which is no chat
        // to file it in; the phone's own call log files that one in its group.
        if matches!(call.from.server, whatsapp_rust::prelude::Server::Call) {
            return;
        }
        let timestamp = call.timestamp.as_secs();
        // The notice only says that the call did not ring here. An entry the call already has
        // knows at least that much, and can say that it was answered on the phone. One filed
        // from the call's end moves to when it rang, which only the notice tells.
        let Some(filed) = self.filed_call(&call.call_id) else {
            return;
        };
        if !filed.is_empty() {
            for mut message in filed {
                let elsewhere = matches!(
                    message.content,
                    Content::Call {
                        status: calls::CallOutcome::AnsweredElsewhere
                            | calls::CallOutcome::DeclinedElsewhere,
                        ..
                    }
                );
                if elsewhere && timestamp < message.timestamp {
                    message.timestamp = timestamp;
                    self.refile_call(message);
                }
            }
            return;
        }
        let chat = self.canonical(&call.from);
        self.file_call_entry(CallEntry {
            chat,
            caller: None,
            call_id: call.call_id.clone(),
            from_me: false,
            timestamp,
            video: false,
            status: calls::CallOutcome::Missed,
            duration: 0,
            group: false,
            // The notice names nobody on the call.
            participants: None,
        });
    }

    /// Files a call that never rang here and that another of the account's
    /// devices answered or declined. The offer of a call that came while
    /// ZapFast was closed is filed as missed when it arrives; this corrects
    /// that entry.
    pub(super) fn elsewhere_call_entry(
        &mut self,
        from: &Jid,
        call_id: &str,
        timestamp: i64,
        status: calls::CallOutcome,
    ) {
        let Some(filed) = self.filed_call(call_id) else {
            return;
        };
        if filed.is_empty() {
            // As for a missed call, `@call` is no chat to file it in.
            if !matches!(from.server, whatsapp_rust::prelude::Server::Call) {
                let chat = self.canonical(from);
                self.file_call_entry(CallEntry {
                    chat,
                    caller: None,
                    call_id: call_id.to_owned(),
                    from_me: false,
                    timestamp,
                    video: false,
                    status,
                    duration: 0,
                    group: false,
                    participants: None,
                });
            }
            return;
        }
        for mut message in filed {
            let Content::Call {
                status: was,
                participants,
                ..
            } = &mut message.content
            else {
                continue;
            };
            // Any other entry, such as the phone's own record, knows more.
            if *was != calls::CallOutcome::Missed {
                continue;
            }
            *was = status;
            // A missed group call counted the others on it, not this account.
            if account_was_on_call(status) {
                *participants = participants.map(|count| count + 1);
            }
            self.refile_call(message);
        }
    }

    /// Stores a changed call entry and shows it.
    fn refile_call(&mut self, message: Message) {
        if let Err(error) = self
            .archive
            .insert_with_call_log_state(&message, None, false)
            .and_then(|()| {
                self.archive.restamp(
                    &message.chat,
                    &message.id,
                    message.from_me,
                    message.timestamp,
                )
            })
        {
            log::warn!("[CALL] a call entry could not be corrected: {error}");
            return;
        }
        let chat = message.chat.clone();
        self.emit(Event::Messages {
            chat: chat.clone(),
            messages: vec![message],
            older: false,
            complete: false,
        });
        self.emit_chat(&chat);
    }

    /// ZapFast's own entries for the call `call_id`, whichever chat has them; `None` when they
    /// could not be read, which is not the same as having none.
    fn filed_call(&self, call_id: &str) -> Option<Vec<Message>> {
        let id = format!("{}{call_id}", crate::model::CALL_ENTRY_PREFIX);
        let filed = self
            .archive
            .call_entry_elsewhere(&id, "")
            .and_then(|chats| {
                chats
                    .into_iter()
                    .filter_map(|(chat, _)| {
                        let message = self.archive.message(&chat, &id).transpose()?;
                        Some(message.map(|message| Message { chat, ..message }))
                    })
                    .collect()
            });
        filed
            .inspect_err(|error| {
                log::warn!("[CALL] the call's entries could not be read: {error}");
            })
            .ok()
    }

    /// Files a call from the phone's call log: synced as it happens, or sent
    /// with history when this device was linked.
    pub(super) fn call_log_entry(
        &mut self,
        call_id: &str,
        creator: Option<&Jid>,
        from_me: Option<bool>,
        record: &wa::CallLogRecord,
        backfill: bool,
    ) {
        use wa::call_log_record::CallResult;
        let Some(from_me) = from_me else {
            return;
        };
        let Some(status) = record_status(record, from_me) else {
            return;
        };
        let group = record
            .group_jid
            .as_deref()
            .and_then(|jid| jid.parse::<Jid>().ok());
        let chat = match (&group, from_me) {
            (Some(group), _) => self.canonical(group),
            (None, false) => match creator {
                Some(creator) => self.canonical(&creator.to_non_ad()),
                None => return,
            },
            // Our own call: the other side is its participant. The record
            // can list us too, and a call filed under us lands in "Message
            // yourself" (#919).
            (None, true) => match record
                .participants
                .iter()
                .filter_map(|participant| participant.user_jid.as_deref())
                .filter_map(|jid| jid.parse::<Jid>().ok())
                .map(|peer| self.canonical(&peer.to_non_ad()))
                .find(|peer| !self.is_me(peer))
            {
                Some(peer) => peer,
                None => return,
            },
        };
        // The phone's record names who placed a group call it did not.
        let caller = (group.is_some() && !from_me)
            .then(|| creator.map(|creator| self.canonical(&creator.to_non_ad())))
            .flatten();
        let participants = group.is_some().then(|| {
            counted_people(
                record
                    .participants
                    .iter()
                    .filter(|participant| participant.call_result == Some(CallResult::CONNECTED))
                    .filter_map(|participant| participant.user_jid.as_deref()),
                account_was_on_call(status),
            )
        });
        let entry = CallEntry {
            chat,
            caller,
            call_id: call_id.to_owned(),
            from_me,
            timestamp: record.start_time.unwrap_or(0),
            video: record.is_video.unwrap_or(false),
            status,
            duration: record.duration.unwrap_or(0).max(0) as u64,
            group: group.is_some(),
            participants: participants.flatten(),
        };
        self.file_call_entry_with_source(entry, backfill);
    }

    pub(super) fn clear_call_log(&mut self, through: i64) {
        match self.archive.clear_call_log(through) {
            // The transaction marks every stored call. No separate read can
            // fail between persistence and telling the UI what just happened.
            Ok(()) => self.emit(Event::CallLog {
                entries: Vec::new(),
                session: self.account_session,
            }),
            Err(error) => {
                log::warn!("[CALL] the call log could not be cleared: {error}");
                self.emit(Event::CallLogClearFailed);
            }
        }
    }

    /// Hands the Calls page this account's calls.
    pub(super) fn emit_call_log(&mut self) {
        match self.archive.call_log(crate::archive::CALL_LOG_LIMIT) {
            Ok(entries) => self.emit(Event::CallLog {
                entries,
                session: self.account_session,
            }),
            Err(error) => log::warn!("[CALL] the call log could not be read: {error}"),
        }
    }
}

/// What a call-log record says became of a call; `None` for a call that has
/// not happened yet or is still going on.
fn record_status(record: &wa::CallLogRecord, from_me: bool) -> Option<calls::CallOutcome> {
    use calls::CallOutcome as Status;
    use wa::call_log_record::CallResult;
    Some(match record.call_result? {
        CallResult::CONNECTED => Status::Answered,
        CallResult::REJECTED => Status::Declined,
        CallResult::ACCEPTEDELSEWHERE => Status::AnsweredElsewhere,
        CallResult::MISSED => Status::Missed,
        CallResult::CANCELLED | CallResult::ABANDONED | CallResult::UNAVAILABLE => {
            if from_me {
                Status::NoAnswer
            } else {
                Status::Missed
            }
        }
        CallResult::INVALID | CallResult::FAILED => Status::Failed,
        CallResult::UPCOMING | CallResult::ONGOING => return None,
        _ => return None,
    })
}

/// A call-log message in a chat, as WhatsApp files a call there.
pub(super) fn call_log_content(log: &wa::message::CallLogMessage) -> Content {
    use calls::CallOutcome as Status;
    use wa::message::call_log_message::CallOutcome;
    let status = match log.call_outcome {
        Some(CallOutcome::CONNECTED) | None => Status::Answered,
        Some(CallOutcome::REJECTED) => Status::Declined,
        Some(CallOutcome::ACCEPTED_ELSEWHERE) => Status::AnsweredElsewhere,
        Some(CallOutcome::FAILED) => Status::Failed,
        Some(CallOutcome::ONGOING) => Status::Answered,
        // Missed, silenced while Do Not Disturb was on or for an unknown
        // caller: either way nobody answered.
        _ => Status::Missed,
    };
    let group = log.participants.len() > 1;
    let participants = if group {
        counted_people(
            log.participants
                .iter()
                .filter(|participant| participant.call_outcome == Some(CallOutcome::CONNECTED))
                .filter_map(|participant| participant.jid.as_deref()),
            account_was_on_call(status),
        )
    } else {
        None
    };
    Content::Call {
        video: log.is_video.unwrap_or(false),
        status,
        duration: log.duration_secs.unwrap_or(0).max(0) as u64,
        group,
        participants,
    }
}

/// Whether this account was on the call: answered here or on another of its devices, or cut off
/// after the call was up. One that only rang, one refused, and one that never connected did not
/// put this account on it, and so must not be counted among the people who were.
fn account_was_on_call(status: calls::CallOutcome) -> bool {
    use calls::CallOutcome as Status;
    matches!(
        status,
        Status::Answered | Status::AnsweredElsewhere | Status::ConnectionLost
    )
}

/// How many people a call's own record says were on it: the people it lists as having connected,
/// each counted once, plus this account when the record says it was on the call.
///
/// A record can list a person's device more than once, so the ids are compared without their
/// device suffix. Only the count comes back: who was on the call is never kept.
fn counted_people<'a>(ids: impl Iterator<Item = &'a str>, ours: bool) -> Option<u32> {
    let mut people: Vec<String> = Vec::new();
    for id in ids {
        let Ok(jid) = id.parse::<Jid>() else {
            continue;
        };
        let person = jid.to_non_ad_string();
        if !people.contains(&person) {
            people.push(person);
        }
    }
    let count = people.len() as u32 + u32::from(ours);
    (count > 0).then_some(count)
}

/// A missed call the phone filed as a bare notice in a chat's history.
pub(super) fn missed_call_stub(stub: wa::web_message_info::StubType) -> Option<Content> {
    use wa::web_message_info::StubType;
    let (video, group) = match stub {
        StubType::CALL_MISSED_VOICE => (false, false),
        StubType::CALL_MISSED_VIDEO => (true, false),
        StubType::CALL_MISSED_GROUP_VOICE => (false, true),
        StubType::CALL_MISSED_GROUP_VIDEO => (true, true),
        _ => return None,
    };
    Some(Content::Call {
        video,
        status: calls::CallOutcome::Missed,
        duration: 0,
        group,
        // A notice that the call was missed carries no roster.
        participants: None,
    })
}

/// Device discovery off the worker thread: enumerating opens every audio device to name it, so it
/// runs on a blocking thread rather than on the async loop, where a slow device would hold up
/// message handling and the call's own events.
async fn discover_devices() -> calls::DeviceList {
    tokio::task::spawn_blocking(calls::devices)
        .await
        .unwrap_or_default()
}

/// What the window says when the call service refused a group call we started. The plain words
/// are a catalog key the window translates; any other refusal keeps the generic failure.
fn group_refusal_text(locale: crate::i18n::Locale, refusal: &calls::GroupRefusal) -> String {
    if refusal.not_enabled {
        calls::GROUP_CALLS_NOT_ENABLED.to_owned()
    } else {
        crate::i18n::gettext(locale, "The call could not be started: {detail}")
            .replace("{detail}", &refusal.detail)
    }
}

/// The devices answering a ringing call opens, from its selections checked against the machine.
/// A voice call opens no camera, so its camera stays as picked, unchecked: resolving it would
/// replace a camera picked in Settings with the first one listed, which turning video on would
/// then open, and an unplugged one would be named lost on a call that never uses it. Turning video
/// on checks it then.
fn answered_devices(
    devices: &calls::DeviceList,
    (microphone, speaker, camera): (Option<String>, Option<String>, Option<String>),
    video: bool,
) -> calls::ResolvedDevices {
    if video {
        return calls::resolve_devices(devices, microphone, speaker, camera);
    }
    let mut resolved = calls::resolve_devices(devices, microphone, speaker, None);
    resolved.camera = camera;
    resolved
}

/// The devices a call starts on, from those picked in Settings: checked against the machine's
/// list so one that is unplugged falls back to the default and is named as lost. A voice call
/// takes no camera; a video call with no camera picked takes the first one listed.
fn preferred_call_devices(
    devices: &calls::DeviceList,
    preferred: &crate::settings::DevicePreferences,
    video: bool,
) -> calls::ResolvedDevices {
    let mut resolved = calls::resolve_devices(
        devices,
        preferred.microphone.clone(),
        preferred.speaker.clone(),
        video.then(|| preferred.camera.clone()).flatten(),
    );
    if !video {
        resolved.camera = None;
    }
    preferred.name_lost(&mut resolved.lost_devices);
    resolved
}

/// Whether a chat can take a one-to-one call.
///
/// The interface only draws the call buttons on a person's chat or a group's (which goes to
/// [`Worker::start_group_call`]), but the worker is the boundary rather than the interface: a
/// channel or a broadcast list reaching the 1:1 builder would be refused by the protocol at best
/// and misbehave at worst, so the JID is checked here as well.
fn callable_chat(chat: &str) -> bool {
    matches!(
        crate::model::ChatKind::from_id(chat),
        crate::model::ChatKind::Direct
    )
}

/// Whether an offer may ring in `chat`: a one-to-one offer in a direct chat, a group call's in its
/// group, or, for a call among several people with no group behind it, in its creator's chat.
fn rings_in(chat: &str, group: bool) -> bool {
    match crate::model::ChatKind::from_id(chat) {
        crate::model::ChatKind::Direct => true,
        crate::model::ChatKind::Group => group,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine() -> calls::DeviceList {
        calls::DeviceList {
            microphones: vec![calls::AudioDevice {
                id: "usb-mic".into(),
                label: "USB Microphone".into(),
            }],
            speakers: vec![calls::AudioDevice {
                id: "headset".into(),
                label: "Headset".into(),
            }],
            cameras: vec![
                calls::CameraDevice {
                    id: "0".into(),
                    label: "Integrated Camera".into(),
                },
                calls::CameraDevice {
                    id: "1".into(),
                    label: "USB Webcam".into(),
                },
            ],
        }
    }

    #[test]
    fn a_call_starts_on_the_devices_picked_in_settings() {
        let picked = crate::settings::DevicePreferences {
            microphone: Some("usb-mic".into()),
            speaker: Some("headset".into()),
            camera: Some("1".into()),
            ..Default::default()
        };
        let video = preferred_call_devices(&machine(), &picked, true);
        assert_eq!(video.microphone.as_deref(), Some("usb-mic"));
        assert_eq!(video.speaker.as_deref(), Some("headset"));
        assert_eq!(video.camera.as_deref(), Some("1"));
        assert!(video.lost_devices.is_empty());

        let voice = preferred_call_devices(&machine(), &picked, false);
        assert_eq!(voice.microphone.as_deref(), Some("usb-mic"));
        assert_eq!(voice.camera, None, "a voice call opens no camera");
    }

    #[test]
    fn nothing_picked_is_the_default_sound_and_the_first_camera() {
        let none = crate::settings::DevicePreferences::default();
        let resolved = preferred_call_devices(&machine(), &none, true);
        assert_eq!(resolved.microphone, None);
        assert_eq!(resolved.speaker, None);
        assert_eq!(resolved.camera.as_deref(), Some("0"));
    }

    #[test]
    fn an_unplugged_pick_falls_back_and_is_named() {
        let picked = crate::settings::DevicePreferences {
            microphone: Some("gone-mic".into()),
            speaker: None,
            camera: Some("gone-camera".into()),
            ..Default::default()
        };
        let resolved = preferred_call_devices(&machine(), &picked, true);
        assert_eq!(resolved.microphone, None);
        assert_eq!(resolved.camera.as_deref(), Some("0"));
        let kinds: Vec<_> = resolved.lost_devices.iter().map(|lost| lost.kind).collect();
        assert_eq!(
            kinds,
            vec![calls::DeviceKind::Microphone, calls::DeviceKind::Camera]
        );
    }

    /// Turning a voice call into video with a camera that is gone names it, and a camera that is
    /// still there names nothing.
    #[test]
    fn an_unplugged_camera_is_named_when_a_voice_call_gains_video() {
        let lost = calls::lost_camera(&machine(), Some("gone-camera")).expect("named");
        assert_eq!(lost.kind, calls::DeviceKind::Camera);
        assert_eq!(calls::lost_camera(&machine(), Some("1")), None);
        assert_eq!(calls::lost_camera(&machine(), None), None);
        assert_eq!(
            calls::lost_camera(&calls::DeviceList::default(), Some("gone-camera")),
            None,
            "an empty list knows nothing about what is plugged in"
        );

        let mut call = Call::test_snapshot("5511999999999@s.whatsapp.net");
        call.set_lost_devices(vec![calls::LostDevice {
            kind: calls::DeviceKind::Microphone,
            name: "USB mic".into(),
        }]);
        call.note_lost_device(lost);
        let kinds: Vec<_> = call
            .update()
            .lost_devices
            .iter()
            .map(|lost| lost.kind)
            .collect();
        assert_eq!(
            kinds,
            vec![calls::DeviceKind::Microphone, calls::DeviceKind::Camera],
            "the microphone's warning stays"
        );
    }

    /// Answering a voice call keeps the camera picked in Settings for a later turn to video, even
    /// one unplugged now, and names nothing lost; a video call checks it and falls back.
    #[test]
    fn answering_a_voice_call_leaves_its_camera_for_video_later() {
        let picked = || {
            (
                Some("usb-mic".to_owned()),
                None,
                Some("gone-camera".to_owned()),
            )
        };
        let voice = answered_devices(&machine(), picked(), false);
        assert_eq!(voice.microphone.as_deref(), Some("usb-mic"));
        assert_eq!(voice.camera.as_deref(), Some("gone-camera"));
        assert!(voice.lost_devices.is_empty(), "{:?}", voice.lost_devices);

        let settings_camera = answered_devices(&machine(), (None, None, Some("1".into())), false);
        assert_eq!(settings_camera.camera.as_deref(), Some("1"));
        assert_eq!(
            answered_devices(&machine(), (None, None, None), false).camera,
            None,
            "nothing picked stays the first camera, read when video starts"
        );

        let video = answered_devices(&machine(), picked(), true);
        assert_eq!(video.camera.as_deref(), Some("0"));
        assert_eq!(
            video
                .lost_devices
                .iter()
                .map(|lost| lost.kind)
                .collect::<Vec<_>>(),
            vec![calls::DeviceKind::Camera]
        );
    }

    #[test]
    fn a_ringing_call_starts_on_the_picked_devices() {
        let mut call = Call::test_snapshot("5511999999999@s.whatsapp.net");
        call.prefer_devices(&crate::settings::DevicePreferences {
            microphone: Some("usb-mic".into()),
            speaker: Some("headset".into()),
            camera: Some("1".into()),
            ..Default::default()
        });
        let (microphone, speaker, camera) = call.selections();
        assert_eq!(microphone.as_deref(), Some("usb-mic"));
        assert_eq!(speaker.as_deref(), Some("headset"));
        assert_eq!(
            camera.as_deref(),
            Some("1"),
            "a voice call keeps the picked camera, which turning video on opens"
        );
    }

    /// A call that rang here and whose end never arrived must not keep the account busy: the next
    /// offer would be refused at once, and the caller would hear one ring and the call drop.
    #[test]
    fn a_ring_whose_end_never_came_does_not_refuse_the_next_call() {
        use crate::calls::test_offers::{GROUP, group_offer};
        let (mut worker, events, _, _) = super::super::receipt_tests::worker();
        let mut call = Call::ringing(GROUP.to_owned(), Box::new(group_offer(Vec::new())), false);
        call.rang_ago(calls::RING_LIMIT - std::time::Duration::from_secs(5));
        worker.call = Some(CallRuntime::new(call, None));

        // Still ringing: a second offer meets a busy account.
        assert!(
            worker.call_busy(),
            "a call that is still ringing holds the slot"
        );

        // Rung past any offer with no word of its end: the slot is free again.
        if let Some(runtime) = worker.call.as_mut() {
            runtime
                .call
                .rang_ago(calls::RING_LIMIT + std::time::Duration::from_secs(1));
        }
        assert!(!worker.call_busy(), "a lapsed ring frees the slot");
        assert!(worker.call.is_none());
        let ended = events
            .try_iter()
            .find_map(|event| match event {
                Event::Call(update) => Some(update),
                _ => None,
            })
            .expect("the window hears the ring ended");
        assert_eq!(ended.phase, calls::CallPhase::Failed);
        assert_eq!(ended.outcome, Some(calls::CallOutcome::Missed));
    }

    /// A second Accept clicked while the first answer was on its way reaches the worker after the
    /// call is up. It leaves that call alone: no error, no teardown, no update (#1024).
    #[tokio::test]
    async fn a_second_answer_leaves_the_answered_call_up() {
        let (mut worker, events, _, _) = super::super::receipt_tests::worker();
        let call = Call::test_answered(crate::calls::test_offers::GROUP);
        worker.call = Some(CallRuntime::new(call, None));
        worker.answer_call().await;
        let call = &worker.call.as_ref().expect("the call is still here").call;
        assert_eq!(call.phase(), calls::CallPhase::Accepted);
        let events: Vec<Event> = events.try_iter().collect();
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Event::Error(_) | Event::Call(_))),
            "nothing is reported for an answer that came twice"
        );
    }

    /// A group call reaches the window under the app's own ids, without our own roster entry, and
    /// is filed in its group, under the member who rang, once it is over.
    #[test]
    fn a_group_call_is_drawn_and_filed_under_its_group() {
        use crate::calls::test_offers::{GROUP, group_offer, member};
        let (mut worker, events, _, _) = super::super::receipt_tests::worker();
        worker.archive.ensure_chat(GROUP, "Book club").unwrap();
        // The caller's privacy id is known to be this phone number; ours is our own.
        worker
            .lid_to_pn
            .insert("200000000000001".to_owned(), "15550002222".to_owned());
        worker.me_lid = Some("200000000000009@lid".to_owned());
        let incoming = group_offer(vec![
            member("200000000000001", true),
            member("200000000000002", true),
            member("200000000000009", true),
        ]);
        let call = Call::ringing(GROUP.to_owned(), Box::new(incoming), false);
        let update = call.update();
        worker.call = Some(CallRuntime::new(call, None));
        worker.emit_call(update);
        let drawn = events
            .try_iter()
            .find_map(|event| match event {
                Event::Call(update) => Some(update),
                _ => None,
            })
            .expect("the call rings");
        assert_eq!(drawn.chat, GROUP);
        let group = drawn.group.expect("a group call");
        assert_eq!(group.caller.as_deref(), Some("15550002222@s.whatsapp.net"));
        let ids: Vec<&str> = group.participants.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(
            ids,
            ["15550002222@s.whatsapp.net", "200000000000002@lid"],
            "named by phone number where known, and without us"
        );

        // A member's picture reaches the window under their chat id, and turns their tile.
        let image = std::sync::Arc::new(egui::ColorImage::filled([2, 2], egui::Color32::BLACK));
        worker.call_frame(VideoTick::RemoteFrom {
            sender: "200000000000001:5@lid".parse().unwrap(),
            image,
        });
        let events: Vec<Event> = events.try_iter().collect();
        assert!(events.iter().any(|event| matches!(
            event,
            Event::CallVideo { from: Some(id), remote: Some(_), .. }
                if id == "15550002222@s.whatsapp.net"
        )));
        assert!(events.iter().any(|event| matches!(
            event,
            Event::Call(update) if update.group.as_ref().is_some_and(|group| group.participants[0].video)
        )));

        // The caller gives up before we answer: a missed group call, in the group.
        assert!(worker.call_resolved(crate::calls::test_offers::CALL_ID, None));
        let filed = worker.archive.call_log(10).unwrap();
        assert_eq!(filed.len(), 1);
        let entry = &filed[0];
        assert_eq!(entry.chat, GROUP);
        assert_eq!(entry.sender, "15550002222@s.whatsapp.net");
        assert!(!entry.from_me);
        assert!(matches!(
            entry.content,
            Content::Call {
                group: true,
                status: calls::CallOutcome::Missed,
                ..
            }
        ));
    }

    /// With group calls off, a group's offer never becomes this worker's call: the window is told
    /// who is calling, nothing is sent back, the worker stays free for another call, and the call
    /// is filed in its group as it ends, as one that rang here and was answered on the phone.
    #[tokio::test]
    async fn with_group_calls_off_a_group_call_rings_on_the_phone_only() {
        use crate::calls::test_offers::{CALL_ID, GROUP, group_offer, member};
        let _off = calls::override_group_calls(false);
        let (mut worker, events, _, _) = super::super::receipt_tests::worker();
        worker.archive.ensure_chat(GROUP, "Book club").unwrap();
        worker
            .lid_to_pn
            .insert("200000000000001".to_owned(), "15550002222".to_owned());
        let incoming = group_offer(vec![
            member("200000000000001", true),
            member("200000000000002", false),
        ]);
        worker.call_signaling(&incoming).await;
        assert!(worker.call.is_none(), "the worker stays free");
        let first: Vec<Event> = events.try_iter().collect();
        assert!(
            !first.iter().any(|event| matches!(event, Event::Call(_))),
            "no call screen"
        );
        let told = first
            .iter()
            .find_map(|event| match event {
                Event::PhoneOnlyCall(update) => Some(update),
                _ => None,
            })
            .expect("the window is told");
        assert_eq!(told.chat, GROUP);
        assert_eq!(told.phase, calls::CallPhase::Incoming);
        assert_eq!(
            told.group
                .as_ref()
                .and_then(|group| group.caller.as_deref()),
            Some("15550002222@s.whatsapp.net")
        );
        // The same offer again is the same call.
        worker.call_signaling(&incoming).await;
        assert_eq!(worker.phone_only_calls.len(), 1);

        // Answered on the phone: filed in the group, and the window takes its word back.
        assert!(worker.call_resolved(CALL_ID, Some(calls::CallOutcome::AnsweredElsewhere)));
        assert!(worker.phone_only_calls.is_empty());
        let filed = worker.archive.call_log(10).unwrap();
        assert_eq!(filed.len(), 1);
        assert_eq!(filed[0].chat, GROUP);
        assert_eq!(filed[0].sender, "15550002222@s.whatsapp.net");
        assert!(matches!(
            filed[0].content,
            Content::Call {
                group: true,
                status: calls::CallOutcome::AnsweredElsewhere,
                ..
            }
        ));
        assert!(events.try_iter().any(|event| matches!(
            event,
            Event::PhoneOnlyCall(update) if !update.phase.is_live()
        )));
    }

    /// An offer for a group call this account started on the phone does not ring here: starting
    /// the call and inviting someone must not prompt the laptop to join its own call (#1163).
    /// The creator arrives as the privacy id, resolved through the learned pair.
    #[tokio::test]
    async fn a_group_call_offer_this_account_started_does_not_ring_here() {
        use crate::calls::test_offers::{CREATOR, group_offer, member};
        let _on = calls::override_group_calls(true);
        let (mut worker, events, _, _) = super::super::receipt_tests::worker();
        worker.me_pn = Some("15550002222@s.whatsapp.net".to_owned());
        worker
            .lid_to_pn
            .insert("200000000000001".to_owned(), "15550002222".to_owned());
        assert_eq!(CREATOR, "200000000000001@lid");
        let incoming = group_offer(vec![
            member("200000000000001", true),
            member("200000000000002", true),
        ]);
        worker.call_signaling(&incoming).await;
        assert!(
            worker.call.is_none(),
            "the group call we started on the phone does not ring"
        );
        assert!(worker.phone_only_calls.is_empty());
        let events: Vec<Event> = events.try_iter().collect();
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Event::Call(_) | Event::PhoneOnlyCall(_))),
            "no call prompt reaches the window"
        );
    }

    /// With group calls off, our own started group call is not a phone-only prompt either: it
    /// names us as its creator, so it is no invitation for this device to answer.
    #[tokio::test]
    async fn with_group_calls_off_our_own_group_call_offer_is_ignored() {
        use crate::calls::test_offers::{CREATOR, group_offer, member};
        let _off = calls::override_group_calls(false);
        let (mut worker, events, _, _) = super::super::receipt_tests::worker();
        worker.me_lid = Some(CREATOR.to_owned());
        let incoming = group_offer(vec![
            member("200000000000001", true),
            member("200000000000002", false),
        ]);
        worker.call_signaling(&incoming).await;
        assert!(worker.call.is_none());
        assert!(worker.phone_only_calls.is_empty());
        assert!(
            !events
                .try_iter()
                .any(|event| matches!(event, Event::Call(_) | Event::PhoneOnlyCall(_)))
        );
    }

    /// With group calls off, a group call or a call link cannot be started here even if asked:
    /// the window hears it was not placed, and a link says why.
    #[tokio::test]
    async fn with_group_calls_off_nothing_starts_a_group_call() {
        let _off = calls::override_group_calls(false);
        let (mut worker, events, _, _) = super::super::receipt_tests::worker();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        worker
            .start_call(
                "120363000000000009@g.us".to_owned(),
                false,
                7,
                cancel.clone(),
            )
            .await;
        worker
            .join_call_link("AbCdEf1234567890".to_owned(), true, 8, cancel)
            .await;
        assert!(worker.call.is_none());
        let events: Vec<Event> = events.try_iter().collect();
        for generation in [7, 8] {
            assert!(
                events.iter().any(|event| matches!(
                    event,
                    Event::Call(update) if update.generation == generation && !update.phase.is_live()
                )),
                "{generation} was not placed"
            );
        }
        assert!(events.iter().any(
            |event| matches!(event, Event::Error(message) if message == calls::CALL_LINKS_OFF)
        ));
    }

    /// A call joined through a link is filed under the id kept for such calls, which no chat
    /// has, and reaches the Calls page without making a chat of it.
    #[test]
    fn a_call_link_call_is_filed_for_the_calls_page_only() {
        let (mut worker, events, _, _) = super::super::receipt_tests::worker();
        worker.file_call_entry(CallEntry {
            chat: crate::model::CALL_LINK_CHAT.to_owned(),
            caller: None,
            call_id: "LINKCALL".to_owned(),
            from_me: true,
            timestamp: 1_000,
            video: true,
            status: calls::CallOutcome::Answered,
            duration: 75,
            group: true,
            participants: None,
        });
        let filed = worker.archive.call_log(10).unwrap();
        assert_eq!(filed.len(), 1);
        assert_eq!(filed[0].chat, crate::model::CALL_LINK_CHAT);
        assert!(
            worker
                .archive
                .chat(crate::model::CALL_LINK_CHAT)
                .unwrap()
                .is_none(),
            "no chat is made for it"
        );
        let events: Vec<Event> = events.try_iter().collect();
        assert!(
            events
                .iter()
                .any(|event| matches!(event, Event::CallLog { .. }))
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Event::Messages { .. } | Event::ChatUpdated(_)))
        );
    }

    #[test]
    fn a_group_call_rings_in_its_group_and_nowhere_else() {
        assert!(rings_in("15551234567@s.whatsapp.net", false));
        assert!(
            rings_in("15551234567@s.whatsapp.net", true),
            "a call with no group"
        );
        assert!(rings_in("12345-67890@g.us", true));
        assert!(
            !rings_in("12345-67890@g.us", false),
            "a one-to-one offer never rings as a group's"
        );
        assert!(!rings_in("1234567890@broadcast", true));
        assert!(!rings_in("1234567890@newsletter", true));
    }

    #[test]
    fn only_a_one_to_one_chat_can_be_called() {
        assert!(callable_chat("15551234567@s.whatsapp.net"));
        assert!(callable_chat("123456789012345@lid"));
        assert!(!callable_chat("12345-67890@g.us"));
        assert!(!callable_chat("1234567890@broadcast"));
        assert!(!callable_chat("1234567890@newsletter"));
    }

    #[tokio::test]
    async fn clear_call_log_command_refreshes_the_view_without_changing_the_chat() {
        let (mut worker, events, _, _) = super::super::receipt_tests::worker();
        let chat = "15550002222@s.whatsapp.net";
        worker.file_call_entry(CallEntry {
            chat: chat.into(),
            caller: None,
            call_id: "old-call".into(),
            from_me: false,
            timestamp: 90,
            video: false,
            status: calls::CallOutcome::Missed,
            duration: 0,
            group: false,
            participants: None,
        });
        let mut calls = worker.archive.call_log(10).unwrap();
        assert_eq!(calls.len(), 1);
        let id = calls.pop().unwrap().id;
        let _ = events.try_iter().count();

        worker
            .handle_command(Command::ClearCallLog {
                through: 100,
                session: 0,
            })
            .await;

        let events = events.try_iter().collect::<Vec<_>>();
        assert!(
            matches!(events.as_slice(), [Event::CallLog { entries, session: 0 }] if entries.is_empty())
        );
        assert!(worker.archive.message(chat, &id).unwrap().is_some());

        worker.file_call_entry(CallEntry {
            chat: chat.into(),
            caller: None,
            call_id: "different-call".into(),
            from_me: false,
            timestamp: 101,
            video: false,
            status: calls::CallOutcome::Missed,
            duration: 0,
            group: false,
            participants: None,
        });
        let calls = worker.archive.call_log(10).unwrap();
        assert_eq!(
            calls.len(),
            1,
            "the nearby cleared call cannot suppress the new one"
        );

        // The phone later sends the *old* call. Its archived copy stays
        // hidden, and retirement must not delete the distinct newer call.
        let mut phone = worker.archive.message(chat, &id).unwrap().unwrap();
        phone.chat = chat.into();
        phone.id = "old-call".into();
        worker
            .archive
            .insert_with_call_log_state(&phone, None, true)
            .unwrap();
        worker.retire_local_call_twins(&phone);
        let log = worker.archive.call_log(10).unwrap();
        let new_id = format!("{}different-call", crate::model::CALL_ENTRY_PREFIX);
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].id, new_id);
        assert!(worker.archive.message(chat, &new_id).unwrap().is_some());
        assert!(worker.archive.message(chat, "old-call").unwrap().is_some());
    }

    #[tokio::test]
    async fn queued_clear_does_not_apply_to_a_successor_phone_link() {
        let (mut worker, _events, _, _) = super::super::receipt_tests::worker();
        let chat = "15550002222@s.whatsapp.net";
        worker.account_session = 1;
        worker
            .handle_command(Command::ClearCallLog {
                through: 100,
                session: 0,
            })
            .await;
        let entry = CallEntry {
            chat: chat.into(),
            caller: None,
            call_id: "fresh-link-history".into(),
            from_me: false,
            timestamp: 90,
            video: false,
            status: calls::CallOutcome::Missed,
            duration: 0,
            group: false,
            participants: None,
        };
        worker.file_call_entry_with_source(entry, true);
        assert_eq!(worker.archive.call_log(10).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_new_call_from_phone_history_is_not_a_twin_of_a_cleared_call() {
        let (mut worker, _events, _, _) = super::super::receipt_tests::worker();
        let chat = "15550002222@s.whatsapp.net";
        let entry = |id: &str, timestamp| CallEntry {
            chat: chat.into(),
            caller: None,
            call_id: id.into(),
            from_me: false,
            timestamp,
            video: false,
            status: calls::CallOutcome::Missed,
            duration: 0,
            group: false,
            participants: None,
        };
        worker.file_call_entry(entry("old-call", 90));
        worker.clear_call_log(100);

        // The phone history may be the desktop's first copy of a newer call.
        worker.file_call_entry_with_source(entry("same-second", 100), true);
        let log = worker.archive.call_log(10).unwrap();
        assert_eq!(log.len(), 1);
        assert_eq!(
            log[0].id,
            format!("{}same-second", crate::model::CALL_ENTRY_PREFIX)
        );
    }

    #[test]
    fn the_phones_call_log_says_how_each_call_ended() {
        use calls::CallOutcome as Status;
        use wa::call_log_record::CallResult;
        let record = |result| {
            let mut record = wa::CallLogRecord::default();
            record.call_result = result;
            record
        };
        assert_eq!(
            record_status(&record(Some(CallResult::CONNECTED)), true),
            Some(Status::Answered)
        );
        assert_eq!(
            record_status(&record(Some(CallResult::REJECTED)), false),
            Some(Status::Declined)
        );
        assert_eq!(
            record_status(&record(Some(CallResult::ACCEPTEDELSEWHERE)), false),
            Some(Status::AnsweredElsewhere)
        );
        // A call nobody picked up: unanswered when we placed it, missed when
        // it rang here.
        assert_eq!(
            record_status(&record(Some(CallResult::CANCELLED)), true),
            Some(Status::NoAnswer)
        );
        assert_eq!(
            record_status(&record(Some(CallResult::CANCELLED)), false),
            Some(Status::Missed)
        );
        assert_eq!(
            record_status(&record(Some(CallResult::FAILED)), true),
            Some(Status::Failed)
        );
        // Calls still to come or still going on are not filed yet.
        assert_eq!(
            record_status(&record(Some(CallResult::ONGOING)), true),
            None
        );
        assert_eq!(record_status(&record(None), true), None);
    }

    #[test]
    fn a_call_log_message_reads_as_a_call() {
        use wa::message::call_log_message::CallOutcome;
        let mut log = wa::message::CallLogMessage::default();
        log.is_video = Some(true);
        log.call_outcome = Some(CallOutcome::CONNECTED);
        log.duration_secs = Some(754);
        assert!(matches!(
            call_log_content(&log),
            Content::Call {
                video: true,
                status: calls::CallOutcome::Answered,
                duration: 754,
                group: false,
                participants: None,
            }
        ));
        let mut missed = wa::message::CallLogMessage::default();
        missed.call_outcome = Some(CallOutcome::MISSED);
        assert!(matches!(
            call_log_content(&missed),
            Content::Call {
                video: false,
                status: calls::CallOutcome::Missed,
                duration: 0,
                ..
            }
        ));
    }

    /// How many people a call's own record says were on it: the ids it lists as connected, each
    /// person once, plus this account when the record says it was on the call. A record that names
    /// nobody leaves the entry without a count rather than with zero people.
    #[test]
    fn a_records_people_are_counted_once_each() {
        let ids = [
            "4917000000001@lid",
            "4917000000001:4@lid",
            "not a jid",
            "4917000000002@s.whatsapp.net",
        ];
        assert_eq!(
            counted_people(ids.into_iter(), false),
            Some(2),
            "the same person under two device ids is one person, and a malformed id is nobody"
        );
        assert_eq!(
            counted_people(ids.into_iter(), true),
            Some(3),
            "the account is one of the people on the call"
        );
        assert_eq!(counted_people(["not a jid"].into_iter(), false), None);
        assert_eq!(counted_people(std::iter::empty(), false), None);
        assert_eq!(counted_people(std::iter::empty(), true), Some(1));
    }

    /// Whether the entry's own outcome puts this account on the call: a call that only rang, one
    /// refused, and one that never connected did not.
    #[test]
    fn only_an_answered_call_puts_this_account_on_it() {
        use calls::CallOutcome as Status;
        for status in [
            Status::Answered,
            Status::AnsweredElsewhere,
            Status::ConnectionLost,
        ] {
            assert!(account_was_on_call(status), "{status:?}");
        }
        for status in [
            Status::Missed,
            Status::NoAnswer,
            Status::Declined,
            Status::DeclinedElsewhere,
            Status::Busy,
            Status::Failed,
        ] {
            assert!(!account_was_on_call(status), "{status:?}");
        }
    }

    /// A group's call-log message counts the people it lists as having connected, and only them:
    /// a member who refused, a member named twice, and an id that is not one are not people who
    /// were on the call.
    #[test]
    fn a_group_call_log_message_counts_who_connected() {
        use wa::message::call_log_message::{CallOutcome, CallParticipant};
        let participant = |jid: &str, outcome: CallOutcome| {
            let mut person = CallParticipant::default();
            person.jid = Some(jid.to_owned());
            person.call_outcome = Some(outcome);
            person
        };
        let mut log = wa::message::CallLogMessage::default();
        log.is_video = Some(true);
        log.call_outcome = Some(CallOutcome::CONNECTED);
        log.duration_secs = Some(754);
        log.participants = vec![
            participant("4917000000001@s.whatsapp.net", CallOutcome::CONNECTED),
            participant("4917000000001:4@s.whatsapp.net", CallOutcome::CONNECTED),
            participant("4917000000002@s.whatsapp.net", CallOutcome::REJECTED),
        ];
        assert!(
            matches!(
                call_log_content(&log),
                Content::Call {
                    group: true,
                    status: calls::CallOutcome::Answered,
                    participants: Some(2),
                    ..
                }
            ),
            "we were on it and so was one other person: {:?}",
            call_log_content(&log)
        );

        // Nobody connected: a missed group call shows no count rather than zero people.
        let mut missed = wa::message::CallLogMessage::default();
        missed.call_outcome = Some(CallOutcome::MISSED);
        missed.participants = vec![
            participant("4917000000001@s.whatsapp.net", CallOutcome::REJECTED),
            participant("4917000000002@s.whatsapp.net", CallOutcome::REJECTED),
        ];
        assert!(matches!(
            call_log_content(&missed),
            Content::Call {
                group: true,
                status: calls::CallOutcome::Missed,
                participants: None,
                ..
            }
        ));

        // A one-to-one call has nobody to count.
        let mut alone = wa::message::CallLogMessage::default();
        alone.call_outcome = Some(CallOutcome::CONNECTED);
        alone.participants = vec![participant(
            "4917000000001@s.whatsapp.net",
            CallOutcome::CONNECTED,
        )];
        assert!(matches!(
            call_log_content(&alone),
            Content::Call {
                group: false,
                participants: None,
                ..
            }
        ));
    }

    /// The phone's own record of a group call files how many people were on it, and only that:
    /// no name, number, or id of anyone on the call is kept.
    #[tokio::test]
    async fn the_phones_group_record_files_how_many_were_on_the_call() {
        use wa::call_log_record::{CallResult, ParticipantInfo};
        let (mut worker, _events, _inbox, _wa) = super::super::receipt_tests::worker();
        let group = "120363000000000009@g.us";
        let person = |jid: &str, result: CallResult| {
            let mut info = ParticipantInfo::default();
            info.user_jid = Some(jid.to_owned());
            info.call_result = Some(result);
            info
        };
        let mut record = wa::CallLogRecord::default();
        record.call_result = Some(CallResult::CONNECTED);
        record.group_jid = Some(group.to_owned());
        record.duration = Some(754);
        record.start_time = Some(1_700_000_000);
        record.participants = vec![
            person("4917000000001@s.whatsapp.net", CallResult::CONNECTED),
            person("4917000000001:9@s.whatsapp.net", CallResult::CONNECTED),
            person("4917000000002@s.whatsapp.net", CallResult::REJECTED),
        ];
        worker.call_log_entry("CALLGROUP1", None, Some(true), &record, false);
        let filed = worker.archive.call_log(10).unwrap();
        assert_eq!(filed.len(), 1);
        assert_eq!(filed[0].chat, group);
        assert!(
            matches!(
                filed[0].content,
                Content::Call {
                    group: true,
                    status: calls::CallOutcome::Answered,
                    participants: Some(2),
                    ..
                }
            ),
            "this account and one other person: {:?}",
            filed[0].content
        );
        let stored = serde_json::to_string(&filed[0].content).unwrap();
        assert!(stored.contains("\"participants\":2"), "{stored}");
        assert!(
            !stored.contains("4917000000001") && !stored.contains("4917000000002"),
            "only the number is kept: {stored}"
        );
    }

    /// The phone's record of our own call can list this account beside the person called: the
    /// call is filed under that person, never under "Message yourself", and a record naming
    /// nobody else is not filed at all (#919).
    #[tokio::test]
    async fn our_own_call_is_filed_under_the_person_called_not_ourselves() {
        use wa::call_log_record::{CallResult, ParticipantInfo};
        let me = "4917000000001@s.whatsapp.net";
        let peer = "4917000000002@s.whatsapp.net";
        let person = |jid: &str| {
            let mut info = ParticipantInfo::default();
            info.user_jid = Some(jid.to_owned());
            info.call_result = Some(CallResult::CONNECTED);
            info
        };
        let record = |people: &[&str]| {
            let mut record = wa::CallLogRecord::default();
            record.call_result = Some(CallResult::CONNECTED);
            record.duration = Some(7);
            record.start_time = Some(1_700_000_000);
            record.participants = people.iter().map(|jid| person(jid)).collect();
            record
        };
        let (mut worker, _events, _inbox, _wa) = super::super::receipt_tests::worker();
        worker.me_pn = Some(me.to_owned());
        worker.me_lid = Some("200000000000009@lid".to_owned());
        worker.call_log_entry(
            "CALLOWN1",
            None,
            Some(true),
            &record(&["4917000000001:9@s.whatsapp.net", peer]),
            false,
        );
        worker.call_log_entry(
            "CALLOWN2",
            None,
            Some(true),
            &record(&["200000000000009@lid", me]),
            false,
        );
        let filed = worker.archive.call_log(10).unwrap();
        assert_eq!(filed.len(), 1, "{filed:?}");
        assert_eq!(filed[0].chat, peer);
        assert!(filed[0].from_me);
    }

    /// The end of a call as its stanza says it, with the reason it gives.
    fn terminate(from: &Jid, call_id: &str, at: i64, reason: Option<&str>) -> IncomingCall {
        IncomingCall::builder()
            .from(from.clone())
            .stanza_id("STANZA".to_owned())
            .timestamp(whatsapp_rust::wacore::time::from_secs(at).unwrap())
            .offline(true)
            .action(whatsapp_rust::types::call::CallAction::Terminate {
                call_id: call_id.to_owned(),
                call_creator: from.clone(),
                reason: reason.map(str::to_owned),
                duration: None,
                audio_duration: None,
            })
            .build()
    }

    /// A call that came while ZapFast was closed and was answered or declined
    /// on the phone is not left as missed: its offer is replayed as a missed
    /// call's notice, and only the end that follows says what became of it.
    #[tokio::test]
    async fn a_call_dealt_with_on_the_phone_while_away_is_not_missed() {
        use calls::CallOutcome as Status;
        let caller: Jid = "4917000000002@s.whatsapp.net".parse().unwrap();
        let at = 1_700_000_000;
        let notice = whatsapp_rust::types::call::MissedCall::new(
            caller.clone(),
            "CALLAWAY".to_owned(),
            whatsapp_rust::wacore::time::from_secs(at).unwrap(),
            whatsapp_rust::types::call::MissedReason::Offline,
        );
        for (reason, expected) in [
            (Some("accepted_elsewhere"), Status::AnsweredElsewhere),
            (Some("rejected_elsewhere"), Status::DeclinedElsewhere),
            (Some("timeout"), Status::Missed),
            (None, Status::Missed),
        ] {
            for notice_first in [true, false] {
                let (mut worker, events, _inbox, _wa) = super::super::receipt_tests::worker();
                let end = terminate(&caller, "CALLAWAY", at + 5, reason);
                if notice_first {
                    worker.missed_call_entry(&notice);
                    let _ = events.try_iter().count();
                    worker.call_signaling(&end).await;
                    // The open chat is told only of an entry that changed.
                    let told = events
                        .try_iter()
                        .filter(|event| matches!(event, Event::Messages { .. }))
                        .count();
                    assert_eq!(told, usize::from(expected != Status::Missed), "{reason:?}");
                } else {
                    worker.call_signaling(&end).await;
                    worker.missed_call_entry(&notice);
                }
                let filed = worker.archive.call_log(10).unwrap();
                assert_eq!(filed.len(), 1, "{reason:?}, notice first: {notice_first}");
                assert_eq!(filed[0].chat, caller.to_string());
                assert_eq!(
                    filed[0].timestamp, at,
                    "{reason:?}, notice first: {notice_first}"
                );
                assert!(
                    matches!(filed[0].content, Content::Call { status, .. } if status == expected),
                    "{reason:?}, notice first: {notice_first}"
                );
            }
        }
    }

    /// The phone's own record of a call says more than the notices about it:
    /// neither a missed call's nor an end's writes over it, and it writes
    /// over theirs.
    #[tokio::test]
    async fn the_phones_record_of_a_call_outlives_the_notices_about_it() {
        let caller: Jid = "4917000000002@s.whatsapp.net".parse().unwrap();
        let at = 1_700_000_000;
        let notice = whatsapp_rust::types::call::MissedCall::new(
            caller.clone(),
            "CALLAWAY".to_owned(),
            whatsapp_rust::wacore::time::from_secs(at).unwrap(),
            whatsapp_rust::types::call::MissedReason::Offline,
        );
        let end = terminate(&caller, "CALLAWAY", at + 5, Some("accepted_elsewhere"));
        let mut record = wa::CallLogRecord::default();
        record.call_result = Some(wa::call_log_record::CallResult::CONNECTED);
        record.start_time = Some(at);
        record.duration = Some(75);
        record.is_video = Some(true);
        for (record_first, noticed) in [(true, true), (false, true), (false, false)] {
            let (mut worker, _events, _inbox, _wa) = super::super::receipt_tests::worker();
            if record_first {
                worker.call_log_entry("CALLAWAY", Some(&caller), Some(false), &record, false);
            }
            if noticed {
                worker.missed_call_entry(&notice);
            }
            worker.call_signaling(&end).await;
            if !record_first {
                worker.call_log_entry("CALLAWAY", Some(&caller), Some(false), &record, false);
            }
            let filed = worker.archive.call_log(10).unwrap();
            assert_eq!(filed.len(), 1, "record first: {record_first}");
            assert_eq!(filed[0].timestamp, at, "record first: {record_first}");
            assert!(
                matches!(
                    filed[0].content,
                    Content::Call {
                        status: calls::CallOutcome::Answered,
                        duration: 75,
                        video: true,
                        ..
                    }
                ),
                "record first: {record_first}"
            );
        }
    }

    /// A group call filed as missed counted only the others on it. Answered
    /// on the phone, this account was on it too; declined, it was not.
    #[tokio::test]
    async fn a_missed_group_call_answered_on_the_phone_counts_this_account() {
        use calls::CallOutcome as Status;
        let caller: Jid = "4917000000002@s.whatsapp.net".parse().unwrap();
        let at = 1_700_000_000;
        for (reason, known, expected) in [
            ("accepted_elsewhere", Some(1), Some(2)),
            ("rejected_elsewhere", Some(1), Some(1)),
            ("accepted_elsewhere", None, None),
        ] {
            let (mut worker, _events, _inbox, _wa) = super::super::receipt_tests::worker();
            worker.file_call_entry(CallEntry {
                chat: "120363000000000001@g.us".to_owned(),
                caller: Some(caller.to_string()),
                call_id: "CALLGROUP".to_owned(),
                from_me: false,
                timestamp: at,
                video: false,
                status: Status::Missed,
                duration: 0,
                group: true,
                participants: known,
            });
            // Twice, as a stanza can be delivered again.
            for _ in 0..2 {
                worker
                    .call_signaling(&terminate(&caller, "CALLGROUP", at + 5, Some(reason)))
                    .await;
            }
            let filed = worker.archive.call_log(10).unwrap();
            assert_eq!(filed.len(), 1, "{reason}");
            assert!(
                matches!(
                    filed[0].content,
                    Content::Call { group: true, participants, status, .. }
                        if participants == expected && status != Status::Missed
                ),
                "{reason}, known: {known:?}"
            );
        }
    }

    /// A missed group call's notice names only who rang; once the phone's log
    /// names the group, the call is there and not in the caller's own chat,
    /// in either order (#1471).
    #[tokio::test]
    async fn a_missed_group_call_leaves_its_callers_own_chat() {
        use wa::call_log_record::CallResult;
        let caller: Jid = "4917000000002@s.whatsapp.net".parse().unwrap();
        let group = "120363000000000001@g.us";
        let at = 1_700_000_000;
        let missed = |id: &str| {
            whatsapp_rust::types::call::MissedCall::new(
                caller.clone(),
                id.to_owned(),
                whatsapp_rust::wacore::time::from_secs(at).unwrap(),
                whatsapp_rust::types::call::MissedReason::Offline,
            )
        };
        let mut record = wa::CallLogRecord::default();
        record.call_result = Some(CallResult::MISSED);
        record.start_time = Some(at);
        record.group_jid = Some(group.to_owned());
        for notice_first in [true, false] {
            let (mut worker, _events, _inbox, _wa) = super::super::receipt_tests::worker();
            worker.me_pn = Some("4917000000001@s.whatsapp.net".to_owned());
            if notice_first {
                worker.missed_call_entry(&missed("CALLGROUP"));
            }
            worker.call_log_entry("CALLGROUP", Some(&caller), Some(false), &record, false);
            if !notice_first {
                worker.missed_call_entry(&missed("CALLGROUP"));
            }
            // A call from the same person alone stays theirs.
            worker.missed_call_entry(&missed("CALLALONE"));
            let mut chats: Vec<_> = worker
                .archive
                .call_log(10)
                .unwrap()
                .into_iter()
                .map(|entry| (entry.id, entry.chat))
                .collect();
            chats.sort();
            let id = |call: &str| format!("{}{call}", crate::model::CALL_ENTRY_PREFIX);
            assert_eq!(
                chats,
                [
                    (id("CALLALONE"), caller.to_string()),
                    (id("CALLGROUP"), group.to_owned()),
                ],
                "notice first: {notice_first}"
            );
        }
    }

    /// The phone's record of a call in a group deleted since keeps the call
    /// out of its caller's own chat and off an open Calls page, in either
    /// order, without bringing the group back (#896).
    #[tokio::test]
    async fn a_deleted_groups_call_still_leaves_its_callers_own_chat() {
        let caller: Jid = "4917000000002@s.whatsapp.net".parse().unwrap();
        let group = "120363000000000001@g.us";
        let at = 1_700_000_000;
        let missed = |id: &str| {
            whatsapp_rust::types::call::MissedCall::new(
                caller.clone(),
                id.to_owned(),
                whatsapp_rust::wacore::time::from_secs(at).unwrap(),
                whatsapp_rust::types::call::MissedReason::Offline,
            )
        };
        let mut record = wa::CallLogRecord::default();
        record.call_result = Some(wa::call_log_record::CallResult::MISSED);
        record.start_time = Some(at);
        record.group_jid = Some(group.to_owned());
        for notice_first in [true, false] {
            let (mut worker, events, _inbox, _wa) = super::super::receipt_tests::worker();
            worker.ensure_chat(group, None);
            worker
                .archive
                .remove_chat_through(group, at + 10, true)
                .unwrap();
            if notice_first {
                worker.missed_call_entry(&missed("CALLGROUP"));
                assert_eq!(worker.archive.call_log(10).unwrap().len(), 1);
            }
            let _ = events.try_iter().count();
            worker.call_log_entry("CALLGROUP", Some(&caller), Some(false), &record, false);
            let listed = events.try_iter().filter_map(|event| match event {
                Event::CallLog { entries, .. } => Some(entries.len()),
                _ => None,
            });
            // Only a call that was listed has to leave the page.
            let expected: &[usize] = if notice_first { &[0] } else { &[] };
            assert_eq!(listed.collect::<Vec<_>>(), expected);
            if !notice_first {
                worker.missed_call_entry(&missed("CALLGROUP"));
            }
            assert!(
                worker.archive.call_log(10).unwrap().is_empty(),
                "notice first: {notice_first}"
            );
            assert!(worker.archive.chat(group).unwrap().is_none());
            // A call from the same person alone is still theirs.
            worker.missed_call_entry(&missed("CALLALONE"));
            assert_eq!(worker.archive.call_log(10).unwrap().len(), 1);
        }
    }

    /// A missed group call cleared from the Calls page while it stood in its
    /// caller's chat does not come back when it moves to its group.
    #[tokio::test]
    async fn a_cleared_group_call_stays_cleared_when_it_moves_to_its_group() {
        let caller: Jid = "4917000000002@s.whatsapp.net".parse().unwrap();
        let group = "120363000000000001@g.us";
        let at = 1_700_000_000;
        let (mut worker, _events, _inbox, _wa) = super::super::receipt_tests::worker();
        worker.missed_call_entry(&whatsapp_rust::types::call::MissedCall::new(
            caller.clone(),
            "CALLGROUP".to_owned(),
            whatsapp_rust::wacore::time::from_secs(at).unwrap(),
            whatsapp_rust::types::call::MissedReason::Offline,
        ));
        assert_eq!(worker.archive.call_log(10).unwrap().len(), 1);
        worker.clear_call_log(at + 10);

        let mut record = wa::CallLogRecord::default();
        record.call_result = Some(wa::call_log_record::CallResult::MISSED);
        record.start_time = Some(at);
        record.group_jid = Some(group.to_owned());
        worker.call_log_entry("CALLGROUP", Some(&caller), Some(false), &record, false);
        assert!(worker.archive.call_log(10).unwrap().is_empty());
        let id = format!("{}CALLGROUP", crate::model::CALL_ENTRY_PREFIX);
        assert!(worker.archive.message(group, &id).unwrap().is_some());
    }

    /// Call entries an earlier version filed under our own chat are removed
    /// when we connect; the phone's own call messages there, and entries in
    /// other chats, stay (#919).
    #[tokio::test]
    async fn call_entries_filed_under_our_own_chat_are_removed() {
        use crate::model::{CallStatus, Content, Delivery, Message};
        let me = "4917000000001@s.whatsapp.net";
        let peer = "4917000000002@s.whatsapp.net";
        let call = |chat: &str, id: &str| Message {
            id: id.to_owned(),
            chat: chat.to_owned(),
            sender: me.to_owned(),
            sender_name: None,
            from_me: true,
            timestamp: 1_700_000_000,
            history_order: None,
            content: Content::Call {
                video: false,
                status: CallStatus::Answered,
                duration: 7,
                group: false,
                participants: None,
            },
            status: Delivery::None,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        };
        let (mut worker, _events, _inbox, _wa) = super::super::receipt_tests::worker();
        worker.me_pn = Some(me.to_owned());
        let local = format!("{}OWN1", crate::model::CALL_ENTRY_PREFIX);
        for (chat, id) in [(me, local.as_str()), (me, "PHONE1"), (peer, local.as_str())] {
            worker.ensure_chat(chat, None);
            worker
                .archive
                .insert_message(&call(chat, id), None)
                .unwrap();
        }
        worker.drop_own_chat_calls();
        assert!(worker.archive.message(me, &local).unwrap().is_none());
        assert!(worker.archive.message(me, "PHONE1").unwrap().is_some());
        assert!(worker.archive.message(peer, &local).unwrap().is_some());
    }

    /// A group call this device handled is filed with how many people were on it. One answered
    /// here counts this account with the members the roster named; one that only rang, and one
    /// cut off before it came up, count the members and not us.
    #[tokio::test]
    async fn a_group_call_entry_says_how_many_people_were_on_it() {
        use crate::calls::test_offers::{CALL_ID, GROUP, group_offer, member};
        use calls::CallOutcome as Status;
        let _on = calls::override_group_calls(true);
        for (outcome, expected) in [
            (Some(Status::Answered), 2),
            (None, 1),
            (Some(Status::ConnectionLost), 1),
        ] {
            let (mut worker, _events, _, _) = super::super::receipt_tests::worker();
            worker.archive.ensure_chat(GROUP, "Book club").unwrap();
            worker.me_lid = Some("200000000000009@lid".to_owned());
            let incoming = group_offer(vec![
                member("200000000000001", true),
                member("200000000000002", false),
                member("200000000000009", true),
            ]);
            worker.call_signaling(&incoming).await;
            assert!(worker.call.is_some(), "the group's call rings here");
            assert!(worker.call_resolved(CALL_ID, outcome));
            let filed = worker.archive.call_log(10).unwrap();
            assert_eq!(filed.len(), 1);
            assert!(
                matches!(
                    filed[0].content,
                    Content::Call {
                        group: true,
                        participants: Some(count),
                        ..
                    } if count == expected
                ),
                "{outcome:?}: the member on the roster, our own entry left out, and this account only when it answered: {:?}",
                filed[0].content
            );
        }
    }

    #[test]
    fn only_missed_call_notices_become_calls() {
        use wa::web_message_info::StubType;
        assert!(matches!(
            missed_call_stub(StubType::CALL_MISSED_GROUP_VIDEO),
            Some(Content::Call {
                video: true,
                group: true,
                status: calls::CallOutcome::Missed,
                ..
            })
        ));
        assert!(matches!(
            missed_call_stub(StubType::CALL_MISSED_VOICE),
            Some(Content::Call {
                video: false,
                group: false,
                ..
            })
        ));
        assert!(missed_call_stub(StubType::GROUP_CREATE).is_none());
    }
}

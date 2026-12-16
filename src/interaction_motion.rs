//! Event-driven native UI animation state: bounded message entrances,
//! interruptible smooth follow-to-latest scrolling, picker open/close glides,
//! media reveal fades, sticker tap feedback, and bounded initial autoplay for
//! newly sent or live visible animated media.
//!
//! All state stays bounded (at most 32 active entries per lane), completes or
//! suspends immediately under reduced motion or hidden/minimized windows, and
//! requests no repaints once settled.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};

use fastframe_ui::motion::{Curve, Speed};

use crate::animation::LoopState;
use crate::model::{AccountId, ChatId, PickerTab};

/// Maximum concurrently tracked active entrance transitions.
pub const MAX_ENTRANCE_ACTIVE: usize = 32;
/// Maximum concurrently tracked bounded autoplay bursts.
pub const MAX_AUTOPLAY_ACTIVE: usize = 32;
/// Maximum concurrently tracked media reveal fades.
pub const MAX_REVEAL_ACTIVE: usize = 32;

/// Duration of a message bubble entrance animation (~150 ms).
pub const ENTRANCE_DURATION_SECS: f64 = 0.150;
/// Subtle vertical travel for entering bubbles, in logical pixels.
pub const ENTRANCE_OFFSET_PX: f32 = 7.0;
/// Duration of an interruptible smooth scroll-to-latest transition (~160 ms).
pub const SMOOTH_FOLLOW_DURATION_SECS: f32 = 0.160;
/// Duration of picker open/close transitions (~145 ms).
pub const PICKER_TRANSITION_SECS: f64 = 0.145;
/// Duration of media poster/frame reveal opacity fade (~150 ms).
pub const MEDIA_REVEAL_DURATION_SECS: f64 = 0.150;
/// Duration of subtle sticker tile tap feedback inside the picker (~140 ms).
pub const STICKER_PULSE_SECS: f64 = 0.140;
/// Hard ceiling for initial animated sticker/GIF autoplay (1.5 s or 1 loop).
pub const INITIAL_AUTOPLAY_MAX_SECS: f64 = 1.500;
/// Timeout waiting for a stalled or corrupt media decode during initial autoplay.
pub const INITIAL_AUTOPLAY_DECODE_WAIT_SECS: f64 = 4.0;

pub type MessageKey = (AccountId, ChatId, String);

#[derive(Clone, Debug)]
struct EntranceEntry {
    key: MessageKey,
    started: Option<f64>,
}

#[derive(Clone, Debug)]
struct SmoothFollowState {
    account: AccountId,
    chat: ChatId,
    started: Option<f64>,
    duration: f32,
    progress: f32,
}

#[derive(Clone, Debug)]
struct AutoplayEntry {
    key: MessageKey,
    first_seen: Option<f64>,
    playback_started: Option<f64>,
}

#[derive(Clone, Debug)]
struct RevealEntry {
    key: MessageKey,
    pending: bool,
    started: Option<f64>,
}

/// Frame timing and visibility context passed when sampling motion state.
#[derive(Clone, Copy, Debug)]
pub struct SampleFrame {
    pub now: f64,
    pub visible: bool,
    pub active_animate: bool,
    pub reduced: bool,
}

/// Snapshot of a picker closing asynchronously after focus has already left it.
#[derive(Clone, Debug)]
pub struct ClosingPicker {
    pub tab: PickerTab,
    pub anchor: egui::Rect,
    pub started: f64,
}

/// Event-driven transition coordinator owned by `App`.
#[derive(Default)]
pub struct InteractionMotion {
    entrances: VecDeque<EntranceEntry>,
    smooth_follow: Option<SmoothFollowState>,
    autoplays: VecDeque<AutoplayEntry>,
    media_reveals: VecDeque<RevealEntry>,
    picker_state: Option<PickerTab>,
    picker_opened_at: Option<f64>,
    picker_closing: Option<ClosingPicker>,
    sticker_pulse: Option<(PathBuf, f64)>,
}

impl InteractionMotion {
    /// Queues a message for an entrance animation, enforcing [`MAX_ENTRANCE_ACTIVE`].
    ///
    /// Never delays message insertion: when full, the oldest active entrance
    /// yields immediately so newly arriving messages remain unbounded.
    pub fn queue_entrance(&mut self, account: &AccountId, chat: &ChatId, id: &str) {
        if self
            .entrances
            .iter()
            .any(|entry| entry.key.0 == *account && entry.key.1 == *chat && entry.key.2 == id)
        {
            return;
        }
        while self.entrances.len() >= MAX_ENTRANCE_ACTIVE {
            self.entrances.pop_front();
        }
        self.entrances.push_back(EntranceEntry {
            key: (account.clone(), chat.clone(), id.to_owned()),
            started: None,
        });
    }

    /// Re-keys an in-flight provisional animation state when the authoritative
    /// backend message replaces its placeholder id, preventing replay or flicker.
    pub fn reconcile_id(&mut self, account: &AccountId, chat: &ChatId, old_id: &str, new_id: &str) {
        if old_id == new_id {
            return;
        }
        let has_new_entrance = self
            .entrances
            .iter()
            .any(|e| e.key.0 == *account && e.key.1 == *chat && e.key.2 == new_id);
        if has_new_entrance {
            self.entrances
                .retain(|e| !(e.key.0 == *account && e.key.1 == *chat && e.key.2 == old_id));
        } else if let Some(entry) = self
            .entrances
            .iter_mut()
            .find(|e| e.key.0 == *account && e.key.1 == *chat && e.key.2 == old_id)
        {
            entry.key.2 = new_id.to_owned();
        }

        let has_new_autoplay = self
            .autoplays
            .iter()
            .any(|e| e.key.0 == *account && e.key.1 == *chat && e.key.2 == new_id);
        if has_new_autoplay {
            self.autoplays
                .retain(|e| !(e.key.0 == *account && e.key.1 == *chat && e.key.2 == old_id));
        } else if let Some(entry) = self
            .autoplays
            .iter_mut()
            .find(|e| e.key.0 == *account && e.key.1 == *chat && e.key.2 == old_id)
        {
            entry.key.2 = new_id.to_owned();
        }

        let has_new_reveal = self
            .media_reveals
            .iter()
            .any(|e| e.key.0 == *account && e.key.1 == *chat && e.key.2 == new_id);
        if has_new_reveal {
            self.media_reveals
                .retain(|e| !(e.key.0 == *account && e.key.1 == *chat && e.key.2 == old_id));
        } else if let Some(entry) = self
            .media_reveals
            .iter_mut()
            .find(|e| e.key.0 == *account && e.key.1 == *chat && e.key.2 == old_id)
        {
            entry.key.2 = new_id.to_owned();
        }
    }

    /// Samples `(opacity, offset_y_px)` for an actively entering message row.
    ///
    /// Returns `None` once finished, when reduced motion is active, when window
    /// animation is suspended, or if the message was never queued as live.
    pub fn sample_entrance(
        &mut self,
        account: &AccountId,
        chat: &ChatId,
        id: &str,
        frame: SampleFrame,
    ) -> Option<(f32, f32)> {
        let idx = self
            .entrances
            .iter()
            .position(|e| e.key.0 == *account && e.key.1 == *chat && e.key.2 == id)?;
        if frame.reduced || !frame.active_animate {
            self.entrances.remove(idx);
            return None;
        }
        let started = self.entrances[idx].started;
        if !frame.visible && started.is_none() {
            // An unstarted entrance outside the viewport is abandoned so
            // scrolling later never replays stale entrances.
            self.entrances.remove(idx);
            return None;
        }
        let start = *self.entrances[idx].started.get_or_insert(frame.now);
        let t = ((frame.now - start) / ENTRANCE_DURATION_SECS).clamp(0.0, 1.0) as f32;
        if t >= 1.0 {
            self.entrances.remove(idx);
            return None;
        }
        let eased = Curve::Enter.at(t);
        let alpha = (0.15 + 0.85 * eased).clamp(0.0, 1.0);
        let dy = ENTRANCE_OFFSET_PX * (1.0 - eased);
        Some((alpha, dy))
    }

    pub fn active_entrance_count(&self) -> usize {
        self.entrances.len()
    }

    pub fn active_autoplay_count(&self) -> usize {
        self.autoplays.len()
    }

    /// Starts an interruptible ~160 ms smooth scroll-to-latest animation for
    /// `(account, chat)`.
    pub fn start_smooth_follow(&mut self, account: &AccountId, chat: &ChatId) {
        self.smooth_follow = Some(SmoothFollowState {
            account: account.clone(),
            chat: chat.clone(),
            started: None,
            duration: SMOOTH_FOLLOW_DURATION_SECS,
            progress: 0.0,
        });
    }

    /// Immediately cancels any active smooth follow-to-latest transition.
    pub fn cancel_smooth_follow(&mut self) {
        self.smooth_follow = None;
    }

    pub fn is_smooth_following(&self, account: &AccountId, chat: &ChatId) -> bool {
        self.smooth_follow
            .as_ref()
            .is_some_and(|s| s.account == *account && s.chat == *chat)
    }

    /// Advances smooth follow-to-latest for `(account, chat)` and returns the
    /// fraction of the remaining bottom gap (`0.0..=1.0`) to scroll this frame.
    ///
    /// Returns `Some(1.0)` on completion (`t >= 1.0`), clearing the animation.
    pub fn advance_smooth_follow(
        &mut self,
        account: &AccountId,
        chat: &ChatId,
        now: f64,
        dt: f32,
        reduced: bool,
    ) -> Option<f32> {
        let state = self.smooth_follow.as_mut()?;
        if state.account != *account || state.chat != *chat || reduced || state.duration <= 0.0 {
            self.smooth_follow = None;
            return None;
        }
        // Start slightly behind `now` (one frame dt capped) so frame 1 already glides.
        let lead = f64::from(dt.clamp(0.0, 0.05));
        let start = *state.started.get_or_insert(now - lead);
        let t = ((now - start) / f64::from(state.duration)).clamp(0.0, 1.0) as f32;
        if t >= 1.0 || state.progress >= 1.0 {
            self.smooth_follow = None;
            return Some(1.0);
        }
        let eased = Curve::EaseOut.at(t);
        let fraction = ((eased - state.progress) / (1.0 - state.progress)).clamp(0.0, 1.0);
        state.progress = eased;
        Some(fraction)
    }

    /// Queues bounded initial autoplay (at most 1 loop or ~1.5 s) for a newly
    /// sent or visible live animated sticker/GIF.
    pub fn queue_autoplay(&mut self, account: &AccountId, chat: &ChatId, id: &str) {
        if self
            .autoplays
            .iter()
            .any(|e| e.key.0 == *account && e.key.1 == *chat && e.key.2 == id)
        {
            return;
        }
        while self.autoplays.len() >= MAX_AUTOPLAY_ACTIVE {
            self.autoplays.pop_front();
        }
        self.autoplays.push_back(AutoplayEntry {
            key: (account.clone(), chat.clone(), id.to_owned()),
            first_seen: None,
            playback_started: None,
        });
    }

    /// Returns whether an animated sticker or GIF should play its bounded
    /// initial burst this frame, and returns `false` (removing the entry) once
    /// 1 loop or `INITIAL_AUTOPLAY_MAX_SECS` (whichever comes first) finishes.
    pub fn sample_autoplay(
        &mut self,
        account: &AccountId,
        chat: &ChatId,
        id: &str,
        frame: SampleFrame,
        loop_state: LoopState,
    ) -> bool {
        let Some(idx) = self
            .autoplays
            .iter()
            .position(|e| e.key.0 == *account && e.key.1 == *chat && e.key.2 == id)
        else {
            return false;
        };
        if !frame.active_animate || frame.reduced {
            self.autoplays.remove(idx);
            return false;
        }
        if !frame.visible {
            return false;
        }
        let first_seen = *self.autoplays[idx].first_seen.get_or_insert(frame.now);
        match loop_state {
            LoopState::Static | LoopState::Failed => {
                self.autoplays.remove(idx);
                false
            }
            LoopState::Animated(dur) => {
                let started = *self.autoplays[idx]
                    .playback_started
                    .get_or_insert(frame.now);
                let limit = dur.as_secs_f64().clamp(0.15, INITIAL_AUTOPLAY_MAX_SECS);
                if frame.now - started >= limit {
                    self.autoplays.remove(idx);
                    false
                } else {
                    true
                }
            }
            LoopState::Loading => {
                if frame.now - first_seen >= INITIAL_AUTOPLAY_DECODE_WAIT_SECS {
                    self.autoplays.remove(idx);
                    false
                } else {
                    true
                }
            }
        }
    }

    /// Marks an inline media bubble as awaiting decode/download so its first
    /// `Ready` frame fades in over ~150 ms instead of flashing in.
    pub fn note_media_pending(&mut self, account: &AccountId, chat: &ChatId, id: &str) {
        if let Some(existing) = self
            .media_reveals
            .iter_mut()
            .find(|e| e.key.0 == *account && e.key.1 == *chat && e.key.2 == id)
        {
            existing.pending = true;
            return;
        }
        while self.media_reveals.len() >= MAX_REVEAL_ACTIVE {
            self.media_reveals.pop_front();
        }
        self.media_reveals.push_back(RevealEntry {
            key: (account.clone(), chat.clone(), id.to_owned()),
            pending: true,
            started: None,
        });
    }

    /// Samples opacity (`0.0..=1.0`) when freshly loaded media reveals in view.
    ///
    /// Returns `(opacity, still_animating)`.
    pub fn sample_media_reveal(
        &mut self,
        account: &AccountId,
        chat: &ChatId,
        id: &str,
        frame: SampleFrame,
    ) -> (f32, bool) {
        let Some(idx) = self
            .media_reveals
            .iter()
            .position(|e| e.key.0 == *account && e.key.1 == *chat && e.key.2 == id)
        else {
            return (1.0, false);
        };
        if !frame.active_animate || frame.reduced {
            self.media_reveals.remove(idx);
            return (1.0, false);
        }
        if !frame.visible {
            return (1.0, false);
        }
        self.media_reveals[idx].pending = false;
        let start = *self.media_reveals[idx].started.get_or_insert(frame.now);
        let t = ((frame.now - start) / MEDIA_REVEAL_DURATION_SECS).clamp(0.0, 1.0) as f32;
        if t >= 1.0 {
            self.media_reveals.remove(idx);
            return (1.0, false);
        }
        (Curve::EaseOut.at(t).clamp(0.0, 1.0), true)
    }

    /// Tracks picker open/close state and returns `(open_progress_if_animating, closing_ghost)`.
    pub fn sync_picker(
        &mut self,
        open: Option<PickerTab>,
        last_anchor: Option<egui::Rect>,
        now: f64,
        active_animate: bool,
        reduced: bool,
    ) -> (Option<f32>, Option<ClosingPicker>) {
        if reduced || !active_animate {
            self.picker_state = open;
            self.picker_opened_at = None;
            self.picker_closing = None;
            return (None, None);
        }
        match (self.picker_state, open) {
            (None, Some(_)) => {
                self.picker_closing = None;
                self.picker_opened_at = Some(now);
            }
            (Some(old_tab), None) => {
                self.picker_opened_at = None;
                if let Some(anchor) = last_anchor {
                    self.picker_closing = Some(ClosingPicker {
                        tab: old_tab,
                        anchor,
                        started: now,
                    });
                }
            }
            _ => {}
        }
        self.picker_state = open;

        let open_progress = if open.is_some()
            && let Some(start) = self.picker_opened_at
        {
            let t = ((now - start) / PICKER_TRANSITION_SECS).clamp(0.0, 1.0) as f32;
            if t >= 1.0 {
                self.picker_opened_at = None;
                None
            } else {
                Some(t)
            }
        } else {
            None
        };

        let closing = if let Some(closing) = &self.picker_closing {
            if now - closing.started >= PICKER_TRANSITION_SECS {
                self.picker_closing = None;
                None
            } else {
                Some(closing.clone())
            }
        } else {
            None
        };

        (open_progress, closing)
    }

    /// Triggers a brief tap feedback pulse when a sticker tile is clicked.
    pub fn trigger_sticker_pulse(&mut self, path: PathBuf, now: f64) {
        self.sticker_pulse = Some((path, now));
    }

    /// Returns `(pulse_progress_0_to_1)` if the clicked sticker tile is pulsing.
    pub fn sample_sticker_pulse(&mut self, path: &Path, now: f64, reduced: bool) -> Option<f32> {
        let (pulsing, started) = self.sticker_pulse.as_ref()?;
        if pulsing != path {
            return None;
        }
        if reduced {
            self.sticker_pulse = None;
            return None;
        }
        let t = ((now - *started) / STICKER_PULSE_SECS).clamp(0.0, 1.0) as f32;
        if t >= 1.0 {
            self.sticker_pulse = None;
            None
        } else {
            Some(t)
        }
    }

    /// Suspends and drops all nonessential UI animations (on minimize, tray
    /// hide, lock, or reduced motion) so nothing wakes or replays on restore.
    pub fn suspend_all(&mut self) {
        self.entrances.clear();
        self.smooth_follow = None;
        self.autoplays.clear();
        self.media_reveals.clear();
        self.picker_opened_at = None;
        self.picker_closing = None;
        self.sticker_pulse = None;
    }

    /// Prunes entries belonging to evicted, cleared, or deleted messages in `(account, chat)`.
    pub fn prune_conversation(
        &mut self,
        account: &AccountId,
        chat: &ChatId,
        resident_ids: &HashSet<&str>,
    ) {
        self.entrances.retain(|e| {
            e.key.0 != *account || e.key.1 != *chat || resident_ids.contains(e.key.2.as_str())
        });
        self.autoplays.retain(|e| {
            e.key.0 != *account || e.key.1 != *chat || resident_ids.contains(e.key.2.as_str())
        });
        self.media_reveals.retain(|e| {
            e.key.0 != *account || e.key.1 != *chat || resident_ids.contains(e.key.2.as_str())
        });
    }

    /// Clears all motion state tied to `chat` (e.g. when closing/clearing a chat).
    pub fn clear_chat(&mut self, account: &AccountId, chat: &ChatId) {
        self.entrances
            .retain(|e| e.key.0 != *account || e.key.1 != *chat);
        self.autoplays
            .retain(|e| e.key.0 != *account || e.key.1 != *chat);
        self.media_reveals
            .retain(|e| e.key.0 != *account || e.key.1 != *chat);
        if self
            .smooth_follow
            .as_ref()
            .is_some_and(|s| s.account == *account && s.chat == *chat)
        {
            self.smooth_follow = None;
        }
    }

    /// Helper matching `fastframe_ui::motion::Speed::Quick` duration cleanly.
    pub fn quick_seconds(ui: &egui::Ui) -> f32 {
        Speed::Quick.seconds(ui)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn frame(now: f64) -> SampleFrame {
        SampleFrame {
            now,
            visible: true,
            active_animate: true,
            reduced: false,
        }
    }

    #[test]
    fn bounded_entrance_cap_prunes_oldest_without_delay() {
        let mut motion = InteractionMotion::default();
        let acc: AccountId = "1".into();
        let chat: ChatId = "c@s.whatsapp.net".into();
        for i in 0..50 {
            motion.queue_entrance(&acc, &chat, &format!("m-{i}"));
        }
        assert_eq!(motion.active_entrance_count(), MAX_ENTRANCE_ACTIVE);
        // Oldest entries were evicted; newest remain animatable.
        assert!(
            motion
                .sample_entrance(&acc, &chat, "m-0", frame(1.0))
                .is_none()
        );
        assert!(
            motion
                .sample_entrance(&acc, &chat, "m-49", frame(1.0))
                .is_some()
        );
    }

    #[test]
    fn entrance_completes_within_duration_and_respects_reduced_motion() {
        let mut motion = InteractionMotion::default();
        let acc: AccountId = "1".into();
        let chat: ChatId = "c@s.whatsapp.net".into();
        motion.queue_entrance(&acc, &chat, "m1");
        let (alpha0, dy0) = motion
            .sample_entrance(&acc, &chat, "m1", frame(10.0))
            .unwrap();
        assert!((alpha0 - 0.15).abs() < 0.05);
        assert!((dy0 - ENTRANCE_OFFSET_PX).abs() < 0.1);

        let (alpha1, dy1) = motion
            .sample_entrance(&acc, &chat, "m1", frame(10.075))
            .unwrap();
        assert!(alpha1 > alpha0 && alpha1 < 1.0);
        assert!(dy1 < dy0 && dy1 > 0.0);

        // At completion (`150 ms`), entry completes and clears.
        assert!(
            motion
                .sample_entrance(&acc, &chat, "m1", frame(10.16))
                .is_none()
        );
        assert_eq!(motion.active_entrance_count(), 0);

        // Reduced motion clears immediately without scheduling.
        motion.queue_entrance(&acc, &chat, "m2");
        assert!(
            motion
                .sample_entrance(
                    &acc,
                    &chat,
                    "m2",
                    SampleFrame {
                        reduced: true,
                        ..frame(11.0)
                    },
                )
                .is_none()
        );
        assert_eq!(motion.active_entrance_count(), 0);
    }

    #[test]
    fn reconcile_id_transfers_entrance_and_autoplay_without_replay() {
        let mut motion = InteractionMotion::default();
        let acc: AccountId = "1".into();
        let chat: ChatId = "c@s.whatsapp.net".into();
        motion.queue_entrance(&acc, &chat, "local-pending-1");
        motion.queue_autoplay(&acc, &chat, "local-pending-1");

        let (alpha0, _) = motion
            .sample_entrance(&acc, &chat, "local-pending-1", frame(5.0))
            .unwrap();
        assert!(motion.sample_autoplay(
            &acc,
            &chat,
            "local-pending-1",
            frame(5.0),
            LoopState::Animated(Duration::from_secs(1)),
        ));

        motion.reconcile_id(&acc, &chat, "local-pending-1", "server-id-99");
        let (alpha1, _) = motion
            .sample_entrance(&acc, &chat, "server-id-99", frame(5.08))
            .unwrap();
        assert!(alpha1 > alpha0, "resumed in progress instead of replaying");
        assert!(
            motion
                .sample_entrance(&acc, &chat, "server-id-99", frame(5.16))
                .is_none()
        );
        // Autoplay elapsed 1.05 s >= 1.0 s loop: expires cleanly under new id.
        assert!(!motion.sample_autoplay(
            &acc,
            &chat,
            "server-id-99",
            frame(6.05),
            LoopState::Animated(Duration::from_secs(1)),
        ));
    }

    #[test]
    fn bounded_autoplay_caps_at_one_loop_or_1_5s_and_ignores_static() {
        let mut motion = InteractionMotion::default();
        let acc: AccountId = "1".into();
        let chat: ChatId = "c@s.whatsapp.net".into();

        // Short loop (600 ms): stops at 0.60 s (1 loop).
        motion.queue_autoplay(&acc, &chat, "short-gif");
        assert!(motion.sample_autoplay(
            &acc,
            &chat,
            "short-gif",
            frame(1.0),
            LoopState::Animated(Duration::from_millis(600)),
        ));
        assert!(motion.sample_autoplay(
            &acc,
            &chat,
            "short-gif",
            frame(1.4),
            LoopState::Animated(Duration::from_millis(600)),
        ));
        assert!(!motion.sample_autoplay(
            &acc,
            &chat,
            "short-gif",
            frame(1.61),
            LoopState::Animated(Duration::from_millis(600)),
        ));

        // Long loop (5 s): capped at 1.50 s.
        motion.queue_autoplay(&acc, &chat, "long-gif");
        assert!(motion.sample_autoplay(
            &acc,
            &chat,
            "long-gif",
            frame(2.0),
            LoopState::Animated(Duration::from_secs(5)),
        ));
        assert!(!motion.sample_autoplay(
            &acc,
            &chat,
            "long-gif",
            frame(3.55),
            LoopState::Animated(Duration::from_secs(5)),
        ));

        // Static / failed terminate immediately; loading times out cleanly.
        motion.queue_autoplay(&acc, &chat, "static-sticker");
        assert!(!motion.sample_autoplay(
            &acc,
            &chat,
            "static-sticker",
            frame(1.0),
            LoopState::Static
        ));
        motion.queue_autoplay(&acc, &chat, "corrupt");
        assert!(!motion.sample_autoplay(&acc, &chat, "corrupt", frame(1.0), LoopState::Failed));
        motion.queue_autoplay(&acc, &chat, "stalled");
        assert!(motion.sample_autoplay(&acc, &chat, "stalled", frame(10.0), LoopState::Loading));
        assert!(!motion.sample_autoplay(
            &acc,
            &chat,
            "stalled",
            frame(10.0 + INITIAL_AUTOPLAY_DECODE_WAIT_SECS),
            LoopState::Loading,
        ));
    }

    #[test]
    fn smooth_follow_eases_and_cancels_on_interruption() {
        let mut motion = InteractionMotion::default();
        let acc: AccountId = "1".into();
        let chat: ChatId = "c@s.whatsapp.net".into();
        motion.start_smooth_follow(&acc, &chat);
        assert!(motion.is_smooth_following(&acc, &chat));

        let step1 = motion
            .advance_smooth_follow(&acc, &chat, 1.0, 0.016, false)
            .unwrap();
        assert!(step1 > 0.0 && step1 < 1.0);
        let step2 = motion
            .advance_smooth_follow(&acc, &chat, 1.08, 0.016, false)
            .unwrap();
        assert!(step2 > 0.0 && step2 <= 1.0);
        let end = motion
            .advance_smooth_follow(&acc, &chat, 1.18, 0.016, false)
            .unwrap();
        assert_eq!(end, 1.0);
        assert!(!motion.is_smooth_following(&acc, &chat));

        motion.start_smooth_follow(&acc, &chat);
        motion.cancel_smooth_follow();
        assert!(!motion.is_smooth_following(&acc, &chat));
    }

    #[test]
    fn suspend_all_and_picker_transitions_settle_cleanly() {
        let mut motion = InteractionMotion::default();
        let acc: AccountId = "1".into();
        let chat: ChatId = "c@s.whatsapp.net".into();
        let anchor = egui::Rect::from_min_size(egui::pos2(10.0, 500.0), egui::vec2(28.0, 28.0));

        let (open, closing) =
            motion.sync_picker(Some(PickerTab::Stickers), Some(anchor), 1.0, true, false);
        assert!(open.is_some() && closing.is_none());
        let (open_done, _) =
            motion.sync_picker(Some(PickerTab::Stickers), Some(anchor), 1.2, true, false);
        assert!(open_done.is_none());

        let (open2, closing2) = motion.sync_picker(None, Some(anchor), 2.0, true, false);
        assert!(open2.is_none() && closing2.is_some());
        let (_, closing_done) = motion.sync_picker(None, Some(anchor), 2.2, true, false);
        assert!(closing_done.is_none());

        motion.queue_entrance(&acc, &chat, "x");
        motion.queue_autoplay(&acc, &chat, "x");
        motion.start_smooth_follow(&acc, &chat);
        motion.suspend_all();
        assert_eq!(motion.active_entrance_count(), 0);
        assert_eq!(motion.active_autoplay_count(), 0);
        assert!(!motion.is_smooth_following(&acc, &chat));
    }
}

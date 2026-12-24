//! macOS system sleep and wake observation via AppKit's workspace notification
//! center (`NSWorkspaceWillSleepNotification` / `NSWorkspaceDidWakeNotification`).
//!
//! Complements `fastframe-power` (which covers Linux and Windows) so ZapFast
//! can flush pending state before sleep and reconnect accounts immediately on
//! wake.

use std::sync::{Mutex, mpsc};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
use objc2::{AnyThread, DefinedClass, define_class, msg_send, sel};
use objc2_app_kit::{
    NSWorkspace, NSWorkspaceDidWakeNotification, NSWorkspaceWillSleepNotification,
};
use objc2_foundation::{NSNotification, NSNotificationCenter};

/// System sleep and wake transitions delivered by [`Monitor`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The machine is about to sleep (`NSWorkspaceWillSleepNotification`).
    Suspending,
    /// The machine woke from sleep (`NSWorkspaceDidWakeNotification`).
    Resumed,
}

struct ObserverIvars {
    tx: Mutex<mpsc::Sender<Event>>,
    wake: Box<dyn Fn() + Send + Sync>,
    on_sleep: Box<dyn Fn() + Send + Sync>,
}

define_class!(
    // SAFETY:
    // - `NSObject` has no subclassing requirements.
    // - `PowerObserver` does not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[ivars = ObserverIvars]
    struct PowerObserver;

    impl PowerObserver {
        #[unsafe(method(handleWillSleep:))]
        fn handle_will_sleep(&self, _notification: Option<&NSNotification>) {
            // Flush pending state synchronously before returning to AppKit so
            // macOS keeps its sleep-notification delay active until the flush
            // finishes, without waiting on the UI event loop.
            (self.ivars().on_sleep)();
            self.emit(Event::Suspending);
        }

        #[unsafe(method(handleDidWake:))]
        fn handle_did_wake(&self, _notification: Option<&NSNotification>) {
            self.emit(Event::Resumed);
        }
    }

    unsafe impl NSObjectProtocol for PowerObserver {}
);

// SAFETY: `PowerObserver`'s only state is `ObserverIvars` (`Send + Sync`), and
// `NSObject` itself has no thread-confined state.
unsafe impl Send for PowerObserver {}
unsafe impl Sync for PowerObserver {}

impl PowerObserver {
    fn new(
        tx: mpsc::Sender<Event>,
        wake: impl Fn() + Send + Sync + 'static,
        on_sleep: impl Fn() + Send + Sync + 'static,
    ) -> Retained<Self> {
        let this = Self::alloc().set_ivars(ObserverIvars {
            tx: Mutex::new(tx),
            wake: Box::new(wake),
            on_sleep: Box::new(on_sleep),
        });
        // SAFETY: `NSObject`'s designated initializer `init` is safe to call on
        // a freshly allocated instance whose ivars have been initialized.
        unsafe { msg_send![super(this), init] }
    }

    fn emit(&self, event: Event) {
        let sent = self
            .ivars()
            .tx
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .send(event)
            .is_ok();
        if sent {
            (self.ivars().wake)();
        }
    }
}

struct ObserverGuard {
    center: Retained<NSNotificationCenter>,
    observer: Retained<PowerObserver>,
}

impl Drop for ObserverGuard {
    fn drop(&mut self) {
        objc2::rc::autoreleasepool(|_pool| {
            let observer_obj: &AnyObject = &self.observer;
            // SAFETY: `self.observer` was registered on `self.center` and remains
            // retained until after `removeObserver:` returns.
            unsafe {
                self.center.removeObserver(observer_obj);
            }
        });
    }
}

/// Observes macOS sleep and wake notifications on `NSWorkspace`'s notification
/// center and wakes the UI/shell loop whenever an event arrives.
///
/// Unregisters its `NSNotificationCenter` observers automatically on [`Drop`].
pub struct Monitor {
    // Declared before `rx` so the observer is unregistered from
    // `NSNotificationCenter` before the channel receiver closes.
    _guard: ObserverGuard,
    rx: mpsc::Receiver<Event>,
}

impl Monitor {
    /// Registers observers on `NSWorkspace::sharedWorkspace().notificationCenter()`
    /// for `NSWorkspaceWillSleepNotification` and `NSWorkspaceDidWakeNotification`.
    ///
    /// Every delivered notification enqueues an [`Event`] and invokes `wake` so
    /// the host event loop wakes immediately (for example on lid-open). Before
    /// returning from `NSWorkspaceWillSleepNotification`, `on_sleep` runs
    /// synchronously so macOS holds off sleep until pending state finishes
    /// flushing.
    pub fn spawn(
        wake: impl Fn() + Send + Sync + 'static,
        on_sleep: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        objc2::rc::autoreleasepool(|_pool| {
            let center = NSWorkspace::sharedWorkspace().notificationCenter();
            Self::spawn_on(center, wake, on_sleep)
        })
    }

    pub(crate) fn spawn_on(
        center: Retained<NSNotificationCenter>,
        wake: impl Fn() + Send + Sync + 'static,
        on_sleep: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let observer = PowerObserver::new(tx, wake, on_sleep);
        let observer_obj: &AnyObject = &observer;
        // SAFETY:
        // - `observer_obj` implements `handleWillSleep:` and `handleDidWake:`
        //   accepting `Option<&NSNotification>`.
        // - `NSWorkspaceWillSleepNotification` and
        //   `NSWorkspaceDidWakeNotification` are static AppKit notification names.
        // - `ObserverGuard::drop` unregisters `observer_obj` before it deallocates.
        unsafe {
            center.addObserver_selector_name_object(
                observer_obj,
                sel!(handleWillSleep:),
                Some(NSWorkspaceWillSleepNotification),
                None,
            );
            center.addObserver_selector_name_object(
                observer_obj,
                sel!(handleDidWake:),
                Some(NSWorkspaceDidWakeNotification),
                None,
            );
        }
        Self {
            _guard: ObserverGuard { center, observer },
            rx,
        }
    }

    /// Drains all pending sleep/wake events without blocking.
    pub fn poll(&self) -> Vec<Event> {
        self.rx.try_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use objc2_foundation::NSString;

    #[test]
    fn monitor_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<Monitor>();
    }

    #[test]
    fn spawn_and_drop_on_workspace_notification_center() {
        let monitor = Monitor::spawn(|| {}, || {});
        assert!(monitor.poll().is_empty());
        drop(monitor);
    }

    #[test]
    fn delivers_sleep_and_wake_notifications_and_calls_wake() {
        let center = NSNotificationCenter::new();
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_cb = Arc::clone(&wakes);
        let monitor = Monitor::spawn_on(
            center.clone(),
            move || {
                wakes_cb.fetch_add(1, Ordering::SeqCst);
            },
            || {},
        );

        assert!(monitor.poll().is_empty());

        // SAFETY: Static AppKit notification names posted with no sender object.
        unsafe {
            center.postNotificationName_object(NSWorkspaceWillSleepNotification, None);
            center.postNotificationName_object(NSWorkspaceDidWakeNotification, None);
        }

        assert_eq!(monitor.poll(), vec![Event::Suspending, Event::Resumed]);
        assert!(monitor.poll().is_empty());
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn will_sleep_runs_on_sleep_synchronously_before_notification_returns() {
        let center = NSNotificationCenter::new();
        let order = Arc::new(Mutex::new(Vec::new()));
        let wake_order = Arc::clone(&order);
        let sleep_order = Arc::clone(&order);
        let monitor = Monitor::spawn_on(
            center.clone(),
            move || {
                wake_order.lock().unwrap().push("wake");
            },
            move || {
                sleep_order.lock().unwrap().push("sleep");
            },
        );

        // SAFETY: Static AppKit notification name posted with no sender object.
        unsafe {
            center.postNotificationName_object(NSWorkspaceWillSleepNotification, None);
        }

        // `on_sleep` must have completed before `postNotificationName_object`
        // returned, without polling the monitor on the UI loop.
        assert_eq!(*order.lock().unwrap(), vec!["sleep", "wake"]);

        // SAFETY: Static AppKit notification name posted with no sender object.
        unsafe {
            center.postNotificationName_object(NSWorkspaceDidWakeNotification, None);
        }

        assert_eq!(*order.lock().unwrap(), vec!["sleep", "wake", "wake"]);
        assert_eq!(monitor.poll(), vec![Event::Suspending, Event::Resumed]);
    }

    #[test]
    fn drop_unregisters_observer_and_stops_notifications() {
        let center = NSNotificationCenter::new();
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_cb = Arc::clone(&wakes);
        let sleeps = Arc::new(AtomicUsize::new(0));
        let sleeps_cb = Arc::clone(&sleeps);
        let monitor = Monitor::spawn_on(
            center.clone(),
            move || {
                wakes_cb.fetch_add(1, Ordering::SeqCst);
            },
            move || {
                sleeps_cb.fetch_add(1, Ordering::SeqCst);
            },
        );

        drop(monitor);

        // SAFETY: Posting after observer removal must not reach the dropped observer.
        unsafe {
            center.postNotificationName_object(NSWorkspaceWillSleepNotification, None);
            center.postNotificationName_object(NSWorkspaceDidWakeNotification, None);
        }

        assert_eq!(wakes.load(Ordering::SeqCst), 0);
        assert_eq!(sleeps.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn ignores_unrelated_notifications() {
        let center = NSNotificationCenter::new();
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_cb = Arc::clone(&wakes);
        let sleeps = Arc::new(AtomicUsize::new(0));
        let sleeps_cb = Arc::clone(&sleeps);
        let monitor = Monitor::spawn_on(
            center.clone(),
            move || {
                wakes_cb.fetch_add(1, Ordering::SeqCst);
            },
            move || {
                sleeps_cb.fetch_add(1, Ordering::SeqCst);
            },
        );

        let other = NSString::from_str("ZapFastUnrelatedTestNotification");
        // SAFETY: Valid notification name posted with no sender object.
        unsafe {
            center.postNotificationName_object(&other, None);
        }

        assert!(monitor.poll().is_empty());
        assert_eq!(wakes.load(Ordering::SeqCst), 0);
        assert_eq!(sleeps.load(Ordering::SeqCst), 0);
    }
}

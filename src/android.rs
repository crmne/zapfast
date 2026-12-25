//! ZapFast on Android.
//!
//! The interface, the protocol and the archive are the desktops' own. This
//! module and the Java in `android/` stand in for what a desktop provides:
//! the window ([`run`]), the soft keyboard ([`keyboard`]), file pickers
//! ([`dialog`]), and here the clipboard, links, notifications and
//! permissions, each one a call to a method of `MainActivity`.

pub mod dialog;
pub mod keyboard;
mod run;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

use jni::objects::{JClass, JObject, JObjectArray, JString, JValue};
use jni::sys::{jboolean, jint, jlong};
use jni::{JNIEnv, JavaVM};

use crate::notify::NotificationTarget;

/// What Java told the interface thread and it has not taken yet.
#[derive(Default)]
struct Inbox {
    edits: Vec<keyboard::Edit>,
    opened: Vec<NotificationTarget>,
    /// Left, top, right, bottom: what the system bars, a cutout and the
    /// keyboard cover, in pixels.
    insets: [i32; 4],
    /// Whether the phone is in its dark theme.
    dark: Option<bool>,
    /// The activity is going away: save and stop.
    quit: bool,
}

static INBOX: Mutex<Inbox> = Mutex::new(Inbox {
    edits: Vec::new(),
    opened: Vec::new(),
    insets: [0; 4],
    dark: None,
    quit: false,
});

/// Wakes the interface thread. Set once [`run`] has a loop to wake.
static WAKER: OnceLock<crate::backend::Waker> = OnceLock::new();

/// A global reference to the activity. `ndk_context` has only the application
/// it belongs to, which has none of `MainActivity`'s methods.
struct Activity(*mut std::ffi::c_void);

// SAFETY: a JNI global reference may be used from any thread.
unsafe impl Send for Activity {}
// SAFETY: as above.
unsafe impl Sync for Activity {}

/// Set as [`run`] starts, before anything here can be called.
static ACTIVITY: OnceLock<Activity> = OnceLock::new();

fn inbox<T>(read: impl FnOnce(&mut Inbox) -> T) -> T {
    read(&mut INBOX.lock().unwrap_or_else(PoisonError::into_inner))
}

fn wake() {
    if let Some(waker) = WAKER.get() {
        waker.wake();
    }
}

/// Runs `call` with the activity, on whichever thread this is. Every method
/// it reaches in Java moves itself to the main thread when it has to.
///
/// `None` after a Java exception, which is logged by its class alone: its
/// message may quote what was being handled.
fn with_activity<T>(
    what: &str,
    call: impl FnOnce(&mut JNIEnv<'_>, &JObject<'_>) -> jni::errors::Result<T>,
) -> Option<T> {
    let activity = ACTIVITY.get()?;
    // SAFETY: android-activity sets it before `android_main` and it stays
    // valid for as long as the process runs.
    let vm = unsafe { JavaVM::from_raw(ndk_context::android_context().vm().cast()) }.ok()?;
    let mut env = vm.attach_current_thread().ok()?;
    // SAFETY: android-activity keeps the global reference, and one activity
    // lasts as long as the process. `JObject` does not free what it wraps.
    let activity = unsafe { JObject::from_raw(activity.0.cast()) };
    // The interface thread never returns to Java, so nothing else would free
    // the references a call makes.
    let result = env.with_local_frame(16, |env| call(env, &activity));
    match result {
        Ok(value) => Some(value),
        Err(error) => {
            if env.exception_check().unwrap_or(false) {
                let _ = env.exception_clear();
            }
            log::warn!("{what} failed: {error}");
            None
        }
    }
}

/// Calls a method that takes nothing and returns nothing.
fn tell(method: &str) {
    with_activity(method, |env, activity| {
        env.call_method(activity, method, "()V", &[]).map(|_| ())
    });
}

/// Calls a method that takes one switch.
fn tell_whether(method: &str, on: bool) {
    with_activity(method, |env, activity| {
        env.call_method(activity, method, "(Z)V", &[JValue::Bool(on.into())])
            .map(|_| ())
    });
}

/// Calls a method that takes text and answers whether it worked.
fn hand_over(method: &str, text: &str) -> bool {
    with_activity(method, |env, activity| {
        let text = env.new_string(text)?;
        env.call_method(
            activity,
            method,
            "(Ljava/lang/String;)Z",
            &[JValue::Object(&text)],
        )?
        .z()
    })
    .unwrap_or(false)
}

/// Calls a method that answers with text, or with nothing.
fn ask(method: &str) -> Option<String> {
    with_activity(method, |env, activity| {
        let answer = env
            .call_method(activity, method, "()Ljava/lang/String;", &[])?
            .l()?;
        if answer.is_null() {
            return Ok(None);
        }
        let answer = JString::from(answer);
        let text: String = env.get_string(&answer)?.into();
        Ok(Some(text))
    })
    .flatten()
}

/// Opens a web link in the app that handles it.
pub fn open_link(url: &str) -> Result<(), String> {
    hand_over("openLink", url)
        .then_some(())
        .ok_or_else(|| "no app opens this link".to_owned())
}

/// Opens a file in another app, which may read that one file.
pub fn open_file(path: &Path) -> Result<(), String> {
    hand_over("openFile", &path.to_string_lossy())
        .then_some(())
        .ok_or_else(|| "no app opens this kind of file".to_owned())
}

/// Opens the phone's list of downloads.
pub fn show_downloads() -> Result<(), String> {
    with_activity("showDownloads", |env, activity| {
        env.call_method(activity, "showDownloads", "()Z", &[])?.z()
    })
    .unwrap_or(false)
    .then_some(())
    .ok_or_else(|| "no app shows the Download folder".to_owned())
}

/// The clipboard's text, if it holds any.
pub fn clipboard_text() -> Option<String> {
    ask("clipboardText")
}

pub fn set_clipboard_text(text: &str) {
    hand_over("setClipboardText", text);
}

/// A copy of the file or picture on the clipboard.
pub fn clipboard_file() -> Option<PathBuf> {
    ask("clipboardFile").map(PathBuf::from)
}

/// Puts a file on the clipboard; another app reads it when it pastes.
pub fn set_clipboard_file(path: &Path) -> Result<(), String> {
    hand_over("setClipboardFile", &path.to_string_lossy())
        .then_some(())
        .ok_or_else(|| "Android refused the file".to_owned())
}

/// Whether ZapFast may record. When it may not, this asks, and the answer
/// counts from the next try: waiting for it here could stop the interface
/// thread while Android waits for that thread in turn.
pub fn may_record() -> bool {
    with_activity("mayRecord", |env, activity| {
        env.call_method(activity, "mayRecord", "()Z", &[])?.z()
    })
    .unwrap_or(false)
}

/// Goes back to the phone's home screen. ZapFast keeps running.
pub fn leave() {
    tell("leave");
}

/// Shows a notification, replacing an earlier one from the same chat.
pub fn notify(
    title: &str,
    body: &str,
    picture: Option<&Path>,
    silent: bool,
    target: &NotificationTarget,
) -> bool {
    with_activity("showMessage", |env, activity| {
        let title = env.new_string(title)?;
        let body = env.new_string(body)?;
        let picture = match picture {
            Some(path) => JObject::from(env.new_string(path.to_string_lossy())?),
            None => JObject::null(),
        };
        let account = env.new_string(target.account.as_str())?;
        let chat = env.new_string(&target.chat)?;
        let message = match &target.message {
            Some(message) => JObject::from(env.new_string(message)?),
            None => JObject::null(),
        };
        env.call_method(
            activity,
            "showMessage",
            "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;ZLjava/lang/String;Ljava/lang/String;Ljava/lang/String;)Z",
            &[
                JValue::Object(&title),
                JValue::Object(&body),
                JValue::Object(&picture),
                JValue::Bool(silent.into()),
                JValue::Object(&account),
                JValue::Object(&chat),
                JValue::Object(&message),
            ],
        )?
        .z()
    })
    .unwrap_or(false)
}

/// Takes back a chat's notification, or its call's.
pub fn withdraw(target: &NotificationTarget) {
    with_activity("withdraw", |env, activity| {
        let account = env.new_string(target.account.as_str())?;
        let chat = env.new_string(&target.chat)?;
        env.call_method(
            activity,
            "withdraw",
            "(Ljava/lang/String;Ljava/lang/String;Z)V",
            &[
                JValue::Object(&account),
                JValue::Object(&chat),
                JValue::Bool(target.message.is_none().into()),
            ],
        )
        .map(|_| ())
    });
}

fn text(env: &mut JNIEnv<'_>, value: &JString<'_>) -> Option<String> {
    if value.is_null() {
        return None;
    }
    env.get_string(value).ok().map(Into::into)
}

/// Sets an environment variable: where the app's folders are, and what the
/// phone's settings say. Java's own `Os.setenv` is not used because it can
/// reach another copy of the C library, on phones and emulators that
/// translate this one's instructions.
#[unsafe(no_mangle)]
extern "system" fn Java_io_github_abhida_zapfast_MainActivity_nativeSet<'a>(
    mut env: JNIEnv<'a>,
    _class: JClass<'a>,
    name: JString<'a>,
    value: JString<'a>,
) {
    if let (Some(name), Some(value)) = (text(&mut env, &name), text(&mut env, &value)) {
        // SAFETY: the activity calls this only before it starts `android_main`,
        // so no other thread of this library exists to read the environment.
        unsafe { std::env::set_var(name, value) };
    }
}

/// The keyboard changed the text field: see [`keyboard::Edit`].
#[unsafe(no_mangle)]
extern "system" fn Java_io_github_abhida_zapfast_MainActivity_nativeEdit<'a>(
    mut env: JNIEnv<'a>,
    _class: JClass<'a>,
    sequence: jlong,
    before: jint,
    delete: jint,
    insert: JString<'a>,
    after: jint,
) {
    let insert = text(&mut env, &insert).unwrap_or_default();
    inbox(|inbox| {
        inbox.edits.push(keyboard::Edit::Text {
            sequence,
            before,
            delete: delete.max(0) as usize,
            insert,
            after,
        });
    });
    wake();
}

/// The keyboard pressed a key that is no text, by its Android key code.
#[unsafe(no_mangle)]
extern "system" fn Java_io_github_abhida_zapfast_MainActivity_nativeKey<'a>(
    _env: JNIEnv<'a>,
    _class: JClass<'a>,
    sequence: jlong,
    code: jint,
) {
    inbox(|inbox| {
        inbox.edits.push(keyboard::Edit::Key { sequence, code });
    });
    wake();
}

/// The system bars, a cutout or the keyboard cover this much of each side.
#[unsafe(no_mangle)]
extern "system" fn Java_io_github_abhida_zapfast_MainActivity_nativeInsets<'a>(
    _env: JNIEnv<'a>,
    _class: JClass<'a>,
    left: jint,
    top: jint,
    right: jint,
    bottom: jint,
) {
    inbox(|inbox| inbox.insets = [left, top, right, bottom]);
    wake();
}

/// The phone switched between its light and dark theme.
#[unsafe(no_mangle)]
extern "system" fn Java_io_github_abhida_zapfast_MainActivity_nativeDark<'a>(
    _env: JNIEnv<'a>,
    _class: JClass<'a>,
    dark: jboolean,
) {
    inbox(|inbox| inbox.dark = Some(dark != 0));
    wake();
}

/// A notification was tapped.
#[unsafe(no_mangle)]
extern "system" fn Java_io_github_abhida_zapfast_MainActivity_nativeOpen<'a>(
    mut env: JNIEnv<'a>,
    _class: JClass<'a>,
    account: JString<'a>,
    chat: JString<'a>,
    message: JString<'a>,
) {
    let (Some(account), Some(chat)) = (text(&mut env, &account), text(&mut env, &chat)) else {
        return;
    };
    // Other apps can start the activity too, with an account of their own
    // making; only a folder name ZapFast could have made is looked up.
    if !crate::model::AccountId::is_safe(&account) {
        return;
    }
    let message = text(&mut env, &message);
    inbox(|inbox| {
        inbox.opened.push(NotificationTarget {
            account: crate::model::AccountId(account),
            chat,
            message,
        });
    });
    wake();
}

/// The file picker closed: the copies it made, none when it was cancelled.
#[unsafe(no_mangle)]
extern "system" fn Java_io_github_abhida_zapfast_MainActivity_nativePicked<'a>(
    mut env: JNIEnv<'a>,
    _class: JClass<'a>,
    request: jint,
    paths: JObjectArray<'a>,
) {
    let count = env.get_array_length(&paths).unwrap_or(0);
    let mut picked = Vec::new();
    for index in 0..count {
        let Ok(path) = env.get_object_array_element(&paths, index) else {
            break;
        };
        if let Some(path) = text(&mut env, &JString::from(path)) {
            picked.push(PathBuf::from(path));
        }
    }
    dialog::picked(request, picked);
}

/// The activity is being destroyed. Returns once everything is saved, or
/// after a few seconds; Java ends the process then.
#[unsafe(no_mangle)]
extern "system" fn Java_io_github_abhida_zapfast_MainActivity_nativeQuit<'a>(
    _env: JNIEnv<'a>,
    _class: JClass<'a>,
) {
    inbox(|inbox| inbox.quit = true);
    wake();
    run::wait_until_saved();
}

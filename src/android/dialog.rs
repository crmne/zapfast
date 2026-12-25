//! `rfd`'s builder, over Android's document picker.
//!
//! Android gives an app no path to a file it did not make. A picked document
//! is copied into the cache first, so the rest of ZapFast reads it like any
//! other file. Saving needs no dialog: an app may write files of its own into
//! Download, so a save goes to `Download/ZapFast` under a name nothing has.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Mutex, PoisonError};

use jni::objects::JValue;

/// Who waits for which picker.
static WAITING: Mutex<Option<HashMap<i32, Sender<Vec<PathBuf>>>>> = Mutex::new(None);

pub(super) fn picked(request: i32, paths: Vec<PathBuf>) {
    let waiting = WAITING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_default()
        .remove(&request);
    if let Some(waiting) = waiting {
        let _ = waiting.send(paths);
    }
}

/// The one type Android's picker can narrow these extensions to.
fn mime(extensions: &[String]) -> &'static str {
    let all = |of: &[&str]| {
        !extensions.is_empty() && extensions.iter().all(|ext| of.contains(&ext.as_str()))
    };
    if all(&["jpg", "jpeg", "png", "webp", "gif"]) {
        "image/*"
    } else if all(&["wav", "mp3", "ogg", "oga"]) {
        "audio/*"
    } else {
        "*/*"
    }
}

/// `name` in `folder`, numbered when a file has that name already.
fn free_name(folder: &Path, name: &str) -> PathBuf {
    let name = Path::new(name)
        .file_name()
        .map_or_else(|| "file".into(), |name| name.to_string_lossy().into_owned());
    let plain = folder.join(&name);
    if !plain.exists() {
        return plain;
    }
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, format!(".{extension}")),
        _ => (name.as_str(), String::new()),
    };
    (2..)
        .map(|number| folder.join(format!("{stem} ({number}){extension}")))
        .find(|path| !path.exists())
        .expect("some number is free")
}

/// Where saved files go, made when it is missing.
fn downloads() -> Option<PathBuf> {
    let folder = PathBuf::from(super::ask("downloadFolder")?);
    if let Err(error) = std::fs::create_dir_all(&folder) {
        log::warn!("the Download folder cannot be written: {error}");
        return None;
    }
    Some(folder)
}

#[derive(Default)]
pub struct FileDialog {
    extensions: Vec<String>,
    name: String,
}

impl FileDialog {
    pub fn new() -> Self {
        Self::default()
    }

    /// Android's picker has a title of its own.
    pub fn set_title(self, _title: impl Into<String>) -> Self {
        self
    }

    pub fn set_directory(self, _directory: impl AsRef<Path>) -> Self {
        self
    }

    pub fn set_file_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    pub fn add_filter(mut self, _name: impl Into<String>, extensions: &[impl ToString]) -> Self {
        self.extensions
            .extend(extensions.iter().map(ToString::to_string));
        self
    }

    pub fn pick_file(self) -> Option<PathBuf> {
        self.pick(false)?.into_iter().next()
    }

    pub fn pick_files(self) -> Option<Vec<PathBuf>> {
        self.pick(true)
    }

    pub fn pick_folder(self) -> Option<PathBuf> {
        downloads()
    }

    pub fn save_file(self) -> Option<PathBuf> {
        downloads().map(|folder| free_name(&folder, &self.name))
    }

    /// Blocks until the person picked, as the desktops' dialogs do. The
    /// callers run it on a thread that may.
    fn pick(self, several: bool) -> Option<Vec<PathBuf>> {
        static REQUESTS: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(1);
        // `startActivityForResult` takes 16 bits.
        let request = REQUESTS
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .rem_euclid(0x7fff);
        let (sender, answer) = channel();
        WAITING
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert_default()
            .insert(request, sender);
        super::with_activity("pick", |env, activity| {
            let mime = env.new_string(mime(&self.extensions))?;
            env.call_method(
                activity,
                "pick",
                "(ILjava/lang/String;Z)V",
                &[
                    JValue::Int(request),
                    JValue::Object(&mime),
                    JValue::Bool(several.into()),
                ],
            )
            .map(|_| ())
        })?;
        answer.recv().ok().filter(|paths| !paths.is_empty())
    }
}

//! Saves the files of selected messages into one folder the reader picks.
//!
//! A file already on this computer is copied at once. A missing one is
//! downloaded first, patiently ([`fetch_patiently`]): a dropped connection is
//! waited for, a failed transfer is tried again, and a file WhatsApp's servers
//! no longer have is asked for from the phone, more than once. One that still
//! cannot be had never holds up the others: it stays in the run, named with
//! its reason, until it is tried again or given up.

use super::*;
use crate::model::{SavingFile, SavingFiles, SavingState};
use tokio::sync::{Semaphore, watch};

/// Files copied or downloaded at once. One waiting for the phone or for the
/// connection is not among them, so it leaves its place to the next.
const TRANSFERS: usize = 3;
/// Files under way at once, the waiting ones included: every request to the
/// phone counts toward the server's rate limit (#405).
const UNDER_WAY: usize = 8;

/// How long a stopped run waits for the copies it is writing.
const STOPPING: Duration = Duration::from_secs(3);

const OFFLINE: &str = "Not connected to WhatsApp";
const NOT_DOWNLOADED: &str =
    "This file could not be downloaded. Check your internet connection and try again";
const PHONE_SILENT: &str = "Your phone did not answer. Open WhatsApp on it and try again";
const PHONE_REFUSED: &str = "Your phone could not send this file. Try again later";
const NOT_ON_PHONE: &str = "This file is no longer on WhatsApp's servers or on your phone. Ask the sender to send it again";
const EXPIRED: &str = "No longer available on WhatsApp's servers";
const KEYS_MISSING: &str = "Attachment download keys are missing";
const NOT_ARCHIVED: &str = "This attachment is no longer in the archive";
const FILE_GONE: &str = "This file is no longer on this computer";

/// This module's own failures in the interface's language; `None` for others.
pub(super) fn failure_text(
    locale: crate::i18n::Locale,
    failure: &str,
) -> Option<std::borrow::Cow<'static, str>> {
    use crate::i18n::gettext;
    Some(match failure {
        OFFLINE => gettext(locale, "Not connected to WhatsApp"),
        NOT_DOWNLOADED => gettext(
            locale,
            "This file could not be downloaded. Check your internet connection and try again",
        ),
        PHONE_SILENT => gettext(
            locale,
            "Your phone did not answer. Open WhatsApp on it and try again",
        ),
        PHONE_REFUSED => gettext(
            locale,
            "Your phone could not send this file. Try again later",
        ),
        NOT_ON_PHONE => gettext(
            locale,
            "This file is no longer on WhatsApp's servers or on your phone. Ask the sender to send it again",
        ),
        KEYS_MISSING => gettext(locale, "Attachment download keys are missing"),
        FILE_GONE => gettext(locale, "This file is no longer on this computer"),
        _ => return None,
    })
}

/// Why a transfer failed, as far as the next try depends on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum FetchFailure {
    /// Fetching it again would not help, and why: this computer could not
    /// write the file, or its keys are missing.
    Final(String),
    /// The servers no longer have the file under this address, or the message
    /// never named one. Only the phone can give a new one.
    Expired,
    /// Anything else, a dropped connection above all.
    Network,
}

impl FetchFailure {
    pub(super) fn of(error: &whatsapp_rust::download::ClientDownloadError) -> Self {
        use whatsapp_rust::ErrorChainExt;
        use whatsapp_rust::download::ClientDownloadError as E;
        use whatsapp_rust::wacore::download::DownloadPreparationError::{self, self as P};
        match error {
            E::WriterCleanup { cleanup, .. } => Self::Final(cleanup.to_string()),
            E::WriterIo(_) | E::ResourcePolicy(_) => Self::Final(
                error
                    .sources()
                    .find_map(|cause| cause.downcast_ref::<std::io::Error>())
                    .map_or_else(|| error.to_string(), ToString::to_string),
            ),
            // The phone gives a new address, and the check on the first copy's
            // encryption goes with it. Without the right keys no copy of the
            // file could be read.
            E::Preparation(_) => match error
                .sources()
                .find_map(|cause| cause.downcast_ref::<DownloadPreparationError>())
            {
                Some(
                    P::MissingEncryptedHash
                    | P::InvalidEncryptedHashLength
                    | P::MissingDirectPath
                    | P::InvalidDirectPath
                    | P::InvalidDirectPathPort
                    | P::OriginChanged,
                ) => Self::Expired,
                _ => Self::Final(KEYS_MISSING.to_owned()),
            },
            E::ReferenceRejected(_) => Self::Expired,
            _ if matches!(error.http_status(), Some(403 | 404 | 410)) => Self::Expired,
            _ => Self::Network,
        }
    }
}

/// What came of asking the phone for a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PhoneAnswer {
    /// It uploaded the file again, under this path.
    Uploaded(String),
    /// It does not have the file either.
    Missing,
    /// It said nothing, or could not be reached.
    Silent,
    /// It, or WhatsApp on the way, refused this time.
    Refused,
    /// This file is none a phone can be asked for, such as a channel's.
    Unasked,
}

impl PhoneAnswer {
    pub(super) fn of(
        answer: Option<Result<MediaRetryResult, whatsapp_rust::MediaReuploadError>>,
    ) -> Self {
        use whatsapp_rust::MediaReuploadError as E;
        match answer {
            None => Self::Unasked,
            Some(Ok(MediaRetryResult::Success { direct_path, .. })) => Self::Uploaded(direct_path),
            Some(Ok(MediaRetryResult::NotFound)) => Self::Missing,
            Some(Ok(MediaRetryResult::GeneralError | MediaRetryResult::DecryptionError)) => {
                Self::Refused
            }
            Some(Err(E::Timeout { .. } | E::Cancelled { .. } | E::Client(_))) => Self::Silent,
            Some(Err(_)) => Self::Refused,
        }
    }
}

/// Where a file comes from: WhatsApp's servers and the phone, or a test.
pub(super) trait Source {
    fn connected(&self) -> bool;
    /// One transfer, from `direct_path` when the phone gave a new one.
    async fn fetch(&mut self, direct_path: Option<&str>) -> Result<PathBuf, FetchFailure>;
    async fn ask_phone(&mut self) -> PhoneAnswer;
}

/// How long to keep trying.
#[derive(Clone, Copy)]
pub(super) struct Waits {
    /// Before each new try of a failed transfer.
    retries: &'static [Duration],
    /// Before each request to the phone.
    phone: &'static [Duration],
    /// For the connection to come back, and how often to look.
    offline: Duration,
    look: Duration,
}

const WAITS: Waits = Waits {
    retries: &[
        Duration::from_secs(2),
        Duration::from_secs(8),
        Duration::from_secs(20),
    ],
    phone: &[
        Duration::ZERO,
        Duration::from_secs(5),
        Duration::from_secs(20),
    ],
    offline: Duration::from_secs(120),
    look: Duration::from_millis(500),
};

/// The run a download belongs to: whether it still goes on, and how it hears
/// what the download is waiting for.
pub(super) struct Patience {
    run: watch::Receiver<()>,
    folder: PathBuf,
    /// The run's [`TRANSFERS`] places, one held during each transfer.
    places: Arc<Semaphore>,
    waits: Waits,
    stage: Box<dyn Fn(SavingState) + Send + Sync>,
}

impl Patience {
    /// Where the run saves its files.
    pub(super) fn folder(&self) -> &Path {
        &self.folder
    }

    /// Whether the run was stopped, which drops its sender.
    fn stopped(&self) -> bool {
        self.run.has_changed().is_err()
    }

    /// `operation`'s result, or `None` once the run is stopped.
    async fn unless_stopped<T>(
        &mut self,
        operation: impl std::future::Future<Output = T>,
    ) -> Option<T> {
        tokio::select! {
            // First, so that a stopped run starts nothing.
            biased;
            // The sender never sends, so this ends only with the run.
            _ = self.run.changed() => None,
            result = operation => Some(result),
        }
    }

    /// Lets `wait` pass. `false` once the run is stopped.
    async fn pause(&mut self, wait: Duration) -> bool {
        !self.stopped()
            && (wait.is_zero()
                || self
                    .unless_stopped(tokio::time::sleep(wait))
                    .await
                    .is_some())
    }

    /// Waits for the connection to be up. `false` when it stays down too long
    /// or the run is stopped.
    async fn connection(&mut self, source: &impl Source) -> bool {
        if source.connected() {
            return true;
        }
        (self.stage)(SavingState::Reconnecting);
        let given_up = Instant::now() + self.waits.offline;
        while !source.connected() {
            if Instant::now() >= given_up || !self.pause(self.waits.look).await {
                return false;
            }
        }
        true
    }
}

/// Fetches a file, trying again what can be tried again: see the module. A
/// stopped run lets a transfer under way finish, and starts nothing new.
pub(super) async fn fetch_patiently(
    source: &mut impl Source,
    patience: &mut Patience,
) -> Result<PathBuf, String> {
    let mut direct_path: Option<String> = None;
    let mut retries = patience.waits.retries.iter();
    // Never more requests than these in all, also when the phone keeps
    // uploading a file that then cannot be fetched.
    let mut requests = patience.waits.phone.iter();
    let mut reason = PHONE_REFUSED;
    loop {
        if !patience.connection(source).await {
            return Err(OFFLINE.to_owned());
        }
        // After a lost connection, many files go on at the same moment.
        let places = patience.places.clone();
        let Some(place) = patience.unless_stopped(places.acquire_owned()).await else {
            return Err(NOT_DOWNLOADED.to_owned());
        };
        (patience.stage)(SavingState::Downloading);
        let result = source.fetch(direct_path.as_deref()).await;
        drop(place);
        let failure = match result {
            Ok(path) => return Ok(path),
            Err(FetchFailure::Final(error)) => return Err(error),
            Err(failure) => failure,
        };
        let expired = failure == FetchFailure::Expired;
        if !expired && let Some(wait) = retries.next() {
            if !patience.pause(*wait).await {
                return Err(NOT_DOWNLOADED.to_owned());
            }
            continue;
        }
        // The phone also mends a file the servers hold but cannot give, such
        // as a damaged one. What it says is only news about an expired one:
        // otherwise the connection is the likelier trouble, and the servers
        // get another try after each answer.
        let said = |reason: &str| Err(if expired { reason } else { NOT_DOWNLOADED }.to_owned());
        loop {
            let Some(wait) = requests.next() else {
                return said(reason);
            };
            if !patience.pause(*wait).await {
                return said(reason);
            }
            if !patience.connection(source).await {
                return Err(OFFLINE.to_owned());
            }
            (patience.stage)(SavingState::AskingPhone);
            let Some(answer) = patience.unless_stopped(source.ask_phone()).await else {
                return said(reason);
            };
            reason = match answer {
                PhoneAnswer::Uploaded(path) => {
                    direct_path = Some(path);
                    // The new copy gets tries of its own.
                    retries = patience.waits.retries.iter();
                    break;
                }
                PhoneAnswer::Missing if expired => return said(NOT_ON_PHONE),
                PhoneAnswer::Unasked if expired => return said(EXPIRED),
                PhoneAnswer::Missing => NOT_ON_PHONE,
                PhoneAnswer::Unasked => EXPIRED,
                PhoneAnswer::Silent => PHONE_SILENT,
                PhoneAnswer::Refused => PHONE_REFUSED,
            };
            if !expired {
                break;
            }
        }
    }
}

/// The run of the moment, at most one per account.
#[derive(Default)]
pub(super) struct State {
    run: Option<Run>,
    /// Numbers the runs, so what a stopped one left behind is told apart.
    sequence: u64,
    /// Whether [`Worker::pump_saving`] is at work: a download that fails at
    /// once reports from within it.
    pumping: bool,
}

struct Run {
    request: u64,
    chat: ChatId,
    /// `None` while the folder is being picked.
    folder: Option<PathBuf>,
    files: Vec<File>,
    /// Stopped by the reader: it ends once the copies being written are.
    stopped: bool,
    /// Dropped with the run, which ends its downloads' waiting.
    going: watch::Sender<()>,
    places: Arc<Semaphore>,
}

struct File {
    message: String,
    name: String,
    state: SavingState,
    /// Whether its download is this run's own, with the client of now. When
    /// any other fails, the run's own follows.
    own: bool,
    /// A path that turned out to lead nowhere.
    gone: Option<PathBuf>,
}

/// How copying one file into the folder went.
#[derive(Debug)]
pub enum Copied {
    Saved,
    /// The file is no longer where the archive says, or another took its
    /// place.
    Gone(PathBuf),
    Failed(String),
}

impl Run {
    fn shown(&self) -> SavingFiles {
        SavingFiles {
            request: self.request,
            chat: self.chat.clone(),
            files: self
                .files
                .iter()
                .map(|file| SavingFile {
                    message: file.message.clone(),
                    name: file.name.clone(),
                    state: file.state.clone(),
                })
                .collect(),
            stopped: self.stopped,
        }
    }

    /// The next file there is room for.
    fn next(&self) -> Option<usize> {
        if self.stopped {
            return None;
        }
        let count = |wanted: fn(&SavingState) -> bool| {
            self.files.iter().filter(|file| wanted(&file.state)).count()
        };
        let transfers =
            count(|state| matches!(state, SavingState::Downloading | SavingState::Copying));
        let waiting =
            count(|state| matches!(state, SavingState::Reconnecting | SavingState::AskingPhone));
        (transfers < TRANSFERS && transfers + waiting < UNDER_WAY)
            .then(|| {
                self.files
                    .iter()
                    .position(|file| file.state == SavingState::Waiting)
            })
            .flatten()
    }
}

/// The name a message's file is saved under: a document's own, else its kind
/// and send time as **Save as…** offers, made safe for every file system.
fn saved_name(message: &Message) -> Option<String> {
    let media = message.content.media()?;
    let named = |name: &str| {
        // A dot in a name without an extension, as in "Invoice No. 12" or
        // "Invoice 28.12.2026". Only an unknown type may end in digits, as the
        // parts of a split archive do.
        let known = media.mime == "application/pdf" || !media.mime.starts_with("application/");
        let extended = name.rsplit_once('.').is_some_and(|(_, extension)| {
            safe_extension(extension).eq_ignore_ascii_case(extension)
                && !(known && extension.bytes().all(|byte| byte.is_ascii_digit()))
        });
        let name = &if extended {
            name.to_owned()
        } else {
            format!("{name}.{}", extension_for(&media.mime, None))
        };
        let path = named_media_path(Path::new(""), &media.mime, name)?;
        Some(path.to_string_lossy().into_owned())
    };
    let kind = message.content.file_kind();
    message
        .content
        .document_name()
        .and_then(named)
        .or_else(|| {
            let like = format!("file.{}", extension_for(&media.mime, None));
            crate::util::saved_file_name(kind, message.timestamp, Path::new(&like))
        })
        .or_else(|| named(kind))
}

/// Gives every file a name of its own, in order, so that files sent with one
/// name keep the chat's order whichever arrives first. `taken` says whether
/// the folder already has a name. Compared without case, as Windows and macOS
/// do.
fn names_apart(names: Vec<String>, taken: impl Fn(&str) -> bool) -> Vec<String> {
    let mut used = HashSet::new();
    names
        .into_iter()
        .map(|name| {
            (1..)
                .map(|number| numbered_name(&name, number))
                .find(|name| {
                    let key = name.to_lowercase();
                    // The folder may be slow to ask, so only about new names.
                    !used.contains(&key) && !taken(name) && used.insert(key)
                })
                .expect("a free number")
        })
        .collect()
}

/// Whether `path` is a file, with these contents when they are known.
fn holds(path: &Path, digest: Option<&[u8]>) -> bool {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let Some(digest) = digest else {
        return path.is_file();
    };
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut hasher = Sha256::new();
    let mut chunk = vec![0; 64 * 1024];
    loop {
        match file.read(&mut chunk) {
            Ok(0) => return hasher.finalize().as_slice() == digest,
            Ok(read) => hasher.update(&chunk[..read]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return false,
        }
    }
}

impl Worker {
    /// Asks for a folder, then saves these messages' files into it. Messages
    /// without one are left out.
    pub(super) fn save_selected_files(&mut self, chat: &str, messages: &[String]) {
        let Some((request, names)) = self.prepare_saving(chat, messages) else {
            return;
        };
        let commands = self.commands.clone();
        let locale = self.locale;
        let save_dir = shared_save_dir();
        tokio::task::spawn_blocking(move || {
            let mut dialog = rfd::FileDialog::new().set_title(crate::i18n::gettext(
                locale,
                "Choose where to save the files",
            ));
            if let Some(start) = save_dialog_dir(remembered_save_dir(&save_dir)) {
                dialog = dialog.set_directory(start);
            }
            let picked = dialog.pick_folder().map(|folder| {
                note_save_dir(&save_dir, &folder);
                let names = names_apart(names, |name| folder.join(name).exists());
                (folder, names)
            });
            let _ = commands.send(Command::SaveFolderPicked { request, picked });
        });
    }

    /// Sets up a run and returns its number and its files' names. `None` when
    /// one is already open or there is nothing to save.
    fn prepare_saving(&mut self, chat: &str, messages: &[String]) -> Option<(u64, Vec<String>)> {
        if self.saving.run.is_some() {
            return None;
        }
        let chat = self.canonical_str(chat);
        let files: Vec<File> = messages
            .iter()
            .filter_map(|id| {
                let message = self.archive.message(&chat, id).ok().flatten();
                let name = match &message {
                    // Deleted since it was selected: it still counts, and is
                    // named among those that could not be saved.
                    None
                    | Some(Message {
                        content: Content::Revoked,
                        ..
                    }) => {
                        crate::i18n::gettext(self.locale, "This message was deleted").into_owned()
                    }
                    Some(message) => saved_name(message)?,
                };
                Some(File {
                    message: id.clone(),
                    name,
                    state: SavingState::Waiting,
                    own: false,
                    gone: None,
                })
            })
            .collect();
        if files.is_empty() {
            return None;
        }
        let names = files.iter().map(|file| file.name.clone()).collect();
        self.saving.sequence += 1;
        let request = self.saving.sequence;
        self.saving.run = Some(Run {
            request,
            chat,
            folder: None,
            files,
            stopped: false,
            going: watch::Sender::new(()),
            places: Arc::new(Semaphore::new(TRANSFERS)),
        });
        Some((request, names))
    }

    /// Starts the run in the folder picked, or drops it when none was.
    pub(super) fn save_folder_picked(
        &mut self,
        request: u64,
        picked: Option<(PathBuf, Vec<String>)>,
    ) {
        let Some(run) = self.saving_run(request) else {
            return;
        };
        let Some((folder, names)) = picked else {
            self.saving.run = None;
            return;
        };
        run.folder = Some(folder);
        for (file, name) in run.files.iter_mut().zip(names) {
            file.name = name;
        }
        self.pump_saving();
    }

    fn saving_run(&mut self, request: u64) -> Option<&mut Run> {
        self.saving
            .run
            .as_mut()
            .filter(|run| run.request == request)
    }

    /// Starts the files there is room for and tells the window where the run
    /// stands. A run whose files are all saved ends here.
    fn pump_saving(&mut self) {
        if self.saving.pumping {
            return;
        }
        self.saving.pumping = true;
        while let Some(index) = self.saving.run.as_ref().and_then(Run::next) {
            self.start_saving(index);
        }
        self.saving.pumping = false;
        let Some(run) = &self.saving.run else {
            return;
        };
        let mut shown = run.shown();
        // It may have moved to its phone number since.
        shown.chat = self.canonical_str(&run.chat);
        let copying = shown
            .files
            .iter()
            .any(|file| file.state == SavingState::Copying);
        let stopped = run.stopped && !copying;
        if stopped || (shown.finished() && shown.failed() == 0) {
            self.saving.run = None;
        }
        self.emit(Event::SavingFiles(Some(Box::new(shown))));
        if stopped {
            self.emit(Event::SavingFiles(None));
        }
    }

    /// Copies a file that is here, or downloads it.
    fn start_saving(&mut self, index: usize) {
        let Some(run) = &self.saving.run else {
            return;
        };
        let file = &run.files[index];
        let (chat, id) = (self.canonical_str(&run.chat), file.message.clone());
        let message = self.archive.message(&chat, &id).ok().flatten();
        let media = message.as_ref().and_then(|message| message.content.media());
        let here = media
            .and_then(|media| media.path.clone())
            .filter(|path| Some(path) != file.gone.as_ref());
        // Only where two messages name one file does its content decide whose
        // it is. Any other is taken as it is: the reader may have filled in a
        // form, and what we sent need not be byte for byte what went out.
        let rivals = here
            .as_ref()
            .filter(|path| {
                // The cache gives every message a file of its own.
                !path.starts_with(self.dirs.media_cache_dir())
                    && message
                        .as_ref()
                        .is_some_and(|message| matches!(message.content, Content::Document { .. }))
            })
            .and_then(|path| self.archive.files_named_alike(&chat, &id, path).ok())
            .filter(|alike| !alike.is_empty())
            .and_then(|alike| Some((alike, self.attachment_digest(&chat, &id)?)));
        let gone = media.is_none();
        let own = !self.fetching(&chat, &id);
        let reason = super::failure_text(self.locale, NOT_ARCHIVED);
        let commands = self.commands.clone();
        let run = self.saving.run.as_mut().expect("checked above");
        if gone {
            run.files[index].state = SavingState::Failed(reason);
            return;
        }
        if let Some(path) = here {
            self.copy_saving(index, path, rivals);
            return;
        }
        let request = run.request;
        run.files[index].own = own;
        run.files[index].state = SavingState::Downloading;
        if !own {
            return;
        }
        let patience = Patience {
            run: run.going.subscribe(),
            folder: run.folder.clone().unwrap_or_default(),
            places: run.places.clone(),
            waits: WAITS,
            stage: Box::new(move |state| {
                let _ = commands.send(Command::SavingStage {
                    request,
                    index,
                    state,
                });
            }),
        };
        self.start_download(chat, id, None, true, Some(patience));
    }

    /// Whether this message's file is being downloaded, also by a download
    /// from before the chat moved to its phone number.
    fn fetching(&self, chat: &str, id: &str) -> bool {
        self.downloads.iter().any(|(of, message, card)| {
            message == id && card.is_none() && self.canonical_str(of) == chat
        })
    }

    /// The SHA-256 of the file a message holds, as its sender declared it.
    fn attachment_digest(&self, chat: &str, id: &str) -> Option<Vec<u8>> {
        let raw = self.archive.raw(chat, id).ok().flatten()?;
        let message = wa::Message::decode_from_slice(&raw).ok()?;
        let (file, ..) = attachment_of(message.base_message())?;
        file.file_sha256().map(<[u8]>::to_vec)
    }

    /// Copies `source` into the folder. With `rivals`, the paths other messages
    /// give for a file named like it and the digest of this message's own, a
    /// file they share is copied only if it is this message's.
    ///
    /// Every look at a disk is taken off the worker's thread: a network folder
    /// that hangs must not keep it from hearing a stop.
    fn copy_saving(
        &mut self,
        index: usize,
        source: PathBuf,
        rivals: Option<(Vec<PathBuf>, Vec<u8>)>,
    ) {
        let Some(run) = &mut self.saving.run else {
            return;
        };
        let Some(folder) = run.folder.clone() else {
            return;
        };
        let file = &mut run.files[index];
        file.state = SavingState::Copying;
        let (request, name) = (run.request, file.name.clone());
        let commands = self.commands.clone();
        tokio::task::spawn_blocking(move || {
            // Other capitals are another file on Linux.
            let shared = |other: &PathBuf| *other == source || is_same_file(other, &source);
            let digest = rivals
                .filter(|(alike, _)| alike.iter().any(shared))
                .map(|(_, digest)| digest);
            let result = if !holds(&source, digest.as_deref()) {
                Copied::Gone(source)
            } else if source
                .parent()
                .is_some_and(|parent| is_same_file(parent, &folder))
            {
                // The reader picked the very folder it was downloaded to.
                Copied::Saved
            } else {
                match save_album_copy(&source, &folder, &name) {
                    Ok(_) => Copied::Saved,
                    Err(error) => Copied::Failed(error.to_string()),
                }
            };
            let _ = commands.send(Command::SavingCopied {
                request,
                index,
                result,
            });
        });
    }

    pub(super) fn saving_copied(&mut self, request: u64, index: usize, result: Copied) {
        let Some(run) = self.saving_run(request) else {
            return;
        };
        let chat = run.chat.clone();
        let file = &mut run.files[index];
        match result {
            Copied::Saved => file.state = SavingState::Saved,
            Copied::Failed(error) => file.state = SavingState::Failed(error),
            // The reader moved or deleted it since: fetch it again, once.
            Copied::Gone(path) if file.gone.is_none() => {
                file.gone = Some(path.clone());
                file.state = SavingState::Waiting;
                let id = file.message.clone();
                let chat = self.canonical_str(&chat);
                self.attachment_missing(&chat, &id, None, &path);
            }
            Copied::Gone(_) => {
                let reason = super::failure_text(self.locale, FILE_GONE);
                if let Some(run) = self.saving_run(request) {
                    run.files[index].state = SavingState::Failed(reason);
                }
            }
        }
        self.pump_saving();
    }

    /// A download of the run now waits for something, or goes on.
    pub(super) fn saving_stage(&mut self, request: u64, index: usize, state: SavingState) {
        let Some(run) = self.saving_run(request) else {
            return;
        };
        let file = &mut run.files[index];
        if file.state.fetching() && file.state != state {
            file.state = state;
            self.pump_saving();
        }
    }

    /// A message's file arrived or did not, whoever asked for it.
    pub(super) fn saving_downloaded(
        &mut self,
        chat: &str,
        id: &str,
        card: Option<usize>,
        result: &Result<PathBuf, String>,
    ) {
        let Some(run) = &self.saving.run else {
            return;
        };
        if card.is_some()
            || self.canonical_str(&run.chat) != chat
            // Another download of it goes on, and may still bring it.
            || (result.is_err() && self.fetching(chat, id))
        {
            return;
        }
        let run = self.saving.run.as_mut().expect("checked above");
        let Some(index) = run
            .files
            .iter()
            .position(|file| file.message == id && file.state.fetching())
        else {
            return;
        };
        let file = &mut run.files[index];
        match result {
            Ok(path) => {
                let path = path.clone();
                // Just checked by the download itself.
                self.copy_saving(index, path, None);
            }
            Err(_) if !file.own => file.state = SavingState::Waiting,
            Err(reason) => file.state = SavingState::Failed(reason.clone()),
        }
        self.pump_saving();
    }

    /// Tries the files that failed once more, into the same folder.
    pub(super) fn retry_saving_files(&mut self) {
        let Some(run) = &mut self.saving.run else {
            return;
        };
        for file in &mut run.files {
            if matches!(file.state, SavingState::Failed(_)) {
                file.state = SavingState::Waiting;
                file.gone = None;
            }
        }
        self.pump_saving();
    }

    /// The client was replaced, as after a change of the proxy: downloads that
    /// wait for the old one to connect start again with the new one.
    pub(super) fn saving_client_changed(&mut self) {
        let Some(run) = &mut self.saving.run else {
            return;
        };
        run.going = watch::Sender::new(());
        for file in &mut run.files {
            file.own = false;
        }
    }

    /// Ends the run. What was saved stays, a transfer under way finishes as
    /// an ordinary download, and nothing else is started. Copies being written
    /// are still counted.
    pub(super) fn stop_saving_files(&mut self) {
        let Some(run) = &mut self.saving.run else {
            return;
        };
        if run.folder.is_none() {
            // Its picker is still open, and its answer will count for nothing.
            self.saving.run = None;
            return;
        }
        if run.shown().finished() {
            // Closed after the reader saw what failed.
            self.drop_saving_files();
            return;
        }
        run.stopped = true;
        run.going = watch::Sender::new(());
        // Their downloads are none of the run's any more.
        for file in &mut run.files {
            if file.state.fetching() {
                file.state = SavingState::Waiting;
            }
        }
        let request = run.request;
        self.pump_saving();
        if self.saving.run.is_some() {
            // A drive that hangs must not hold up the next run.
            let commands = self.commands.clone();
            tokio::spawn(async move {
                tokio::time::sleep(STOPPING).await;
                let _ = commands.send(Command::SavingStopped { request });
            });
        }
    }

    /// The copies being written had their time to end after a stop.
    pub(super) fn saving_stopped(&mut self, request: u64) {
        if self.saving_run(request).is_some_and(|run| run.stopped) {
            self.drop_saving_files();
        }
    }

    /// Stops the run when its chat is deleted.
    pub(super) fn stop_saving_from(&mut self, chat: &str) {
        if self
            .saving
            .run
            .as_ref()
            .is_some_and(|run| self.canonical_str(&run.chat) == chat)
        {
            self.stop_saving_files();
        }
    }

    /// Ends the run at once.
    pub(super) fn drop_saving_files(&mut self) {
        if self.saving.run.take().is_some() {
            self.emit(Event::SavingFiles(None));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::receipt_tests::{PEER, worker};
    use super::*;
    use crate::model::{Content, Media};
    use std::sync::Mutex;

    /// Plays back what the servers and the phone say, one answer per question,
    /// and writes down what was asked.
    #[derive(Default)]
    struct Script {
        offline_for: std::cell::Cell<usize>,
        fetches: VecDeque<Result<PathBuf, FetchFailure>>,
        answers: VecDeque<PhoneAnswer>,
        asked: Vec<String>,
        /// The run, stopped during the first transfer.
        stops: Option<watch::Sender<()>>,
    }

    impl Source for Script {
        fn connected(&self) -> bool {
            let left = self.offline_for.get();
            self.offline_for.set(left.saturating_sub(1));
            left == 0
        }

        async fn fetch(&mut self, direct_path: Option<&str>) -> Result<PathBuf, FetchFailure> {
            self.asked
                .push(format!("fetch {}", direct_path.unwrap_or("first")));
            self.stops.take();
            self.fetches.pop_front().expect("a scripted transfer")
        }

        async fn ask_phone(&mut self) -> PhoneAnswer {
            self.asked.push("phone".to_owned());
            self.answers.pop_front().expect("a scripted answer")
        }
    }

    const QUICK: Waits = Waits {
        retries: &[Duration::from_millis(1), Duration::from_millis(1)],
        phone: &[
            Duration::ZERO,
            Duration::from_millis(1),
            Duration::from_millis(1),
        ],
        offline: Duration::from_millis(200),
        look: Duration::from_millis(1),
    };

    type Stages = Arc<Mutex<Vec<SavingState>>>;

    fn patience(run: &watch::Sender<()>) -> (Patience, Stages) {
        let stages = Stages::default();
        let heard = stages.clone();
        let patience = Patience {
            run: run.subscribe(),
            folder: PathBuf::new(),
            places: Arc::new(Semaphore::new(1)),
            waits: QUICK,
            stage: Box::new(move |state| heard.lock().unwrap().push(state)),
        };
        (patience, stages)
    }

    async fn fetch(script: &mut Script) -> (Result<PathBuf, String>, Vec<SavingState>) {
        let run = watch::Sender::new(());
        let (mut patience, stages) = patience(&run);
        let result = fetch_patiently(script, &mut patience).await;
        let stages = stages.lock().unwrap().clone();
        (result, stages)
    }

    fn arrived() -> Result<PathBuf, FetchFailure> {
        Ok(PathBuf::from("here.pdf"))
    }

    #[tokio::test]
    async fn a_dropped_transfer_is_tried_again() {
        let mut script = Script {
            fetches: [
                Err(FetchFailure::Network),
                Err(FetchFailure::Network),
                arrived(),
            ]
            .into(),
            ..Default::default()
        };
        assert!(fetch(&mut script).await.0.is_ok());
        assert_eq!(script.asked, ["fetch first"; 3], "the phone is not needed");
    }

    /// The case WhatsApp Web gives up on: the servers dropped the file, and
    /// the phone takes a while to answer.
    #[tokio::test]
    async fn a_file_the_servers_dropped_comes_from_the_phone() {
        let mut script = Script {
            fetches: [Err(FetchFailure::Expired), arrived()].into(),
            answers: [
                PhoneAnswer::Silent,
                PhoneAnswer::Refused,
                PhoneAnswer::Uploaded("/fresh".into()),
            ]
            .into(),
            ..Default::default()
        };
        let (result, stages) = fetch(&mut script).await;
        assert!(result.is_ok());
        assert_eq!(
            script.asked,
            ["fetch first", "phone", "phone", "phone", "fetch /fresh"]
        );
        assert_eq!(stages.last(), Some(&SavingState::Downloading));
        assert!(stages.contains(&SavingState::AskingPhone));
    }

    #[tokio::test]
    async fn each_failure_says_what_would_help() {
        for (answers, reason) in [
            (vec![PhoneAnswer::Silent; 3], PHONE_SILENT),
            (vec![PhoneAnswer::Refused; 3], PHONE_REFUSED),
            (vec![PhoneAnswer::Missing], NOT_ON_PHONE),
            (vec![PhoneAnswer::Unasked], EXPIRED),
        ] {
            let mut script = Script {
                fetches: [Err(FetchFailure::Expired)].into(),
                answers: answers.into(),
                ..Default::default()
            };
            assert_eq!(fetch(&mut script).await.0, Err(reason.to_owned()));
            assert!(
                script.answers.is_empty(),
                "{reason}: every request was made"
            );
        }
        // A full disk stays full however often the file is fetched.
        let mut script = Script {
            fetches: [Err(FetchFailure::Final("No space left".into()))].into(),
            ..Default::default()
        };
        assert_eq!(fetch(&mut script).await.0, Err("No space left".to_owned()));
        assert_eq!(script.asked, ["fetch first"]);
    }

    /// A file the servers hold but cannot give is asked for as well. When that
    /// fails too, the phone's silence says less than the failed download.
    #[tokio::test]
    async fn a_file_that_never_arrives_is_asked_for_last() {
        let mut script = Script {
            fetches: vec![Err(FetchFailure::Network); 6].into(),
            answers: vec![PhoneAnswer::Silent; 3].into(),
            ..Default::default()
        };
        assert_eq!(fetch(&mut script).await.0, Err(NOT_DOWNLOADED.to_owned()));
        assert_eq!(script.asked[..3], ["fetch first"; 3]);
        assert_eq!(script.asked[3..], ["phone", "fetch first"].repeat(3));
    }

    /// The internet was away for a while with the socket still up. Whatever
    /// the phone says then, the servers have the file.
    #[tokio::test]
    async fn the_servers_get_another_try_after_the_phone() {
        for answer in [
            PhoneAnswer::Missing,
            PhoneAnswer::Unasked,
            PhoneAnswer::Silent,
            PhoneAnswer::Refused,
        ] {
            let mut script = Script {
                fetches: [
                    Err(FetchFailure::Network),
                    Err(FetchFailure::Network),
                    Err(FetchFailure::Network),
                    arrived(),
                ]
                .into(),
                answers: [answer.clone()].into(),
                ..Default::default()
            };
            assert!(fetch(&mut script).await.0.is_ok(), "{answer:?}");
        }
    }

    /// Uploads that never arrive end with the requests there are.
    #[tokio::test]
    async fn a_phone_whose_uploads_expire_is_not_asked_for_ever() {
        let mut script = Script {
            fetches: vec![Err(FetchFailure::Expired); 4].into(),
            answers: vec![PhoneAnswer::Uploaded("/fresh".into()); 3].into(),
            ..Default::default()
        };
        assert!(fetch(&mut script).await.0.is_err());
        assert!(script.fetches.is_empty() && script.answers.is_empty());
    }

    #[tokio::test]
    async fn a_lost_connection_is_waited_for() {
        let mut script = Script {
            offline_for: 5.into(),
            fetches: [arrived()].into(),
            ..Default::default()
        };
        let (result, stages) = fetch(&mut script).await;
        assert!(result.is_ok());
        assert_eq!(
            stages,
            [SavingState::Reconnecting, SavingState::Downloading]
        );

        let mut script = Script {
            offline_for: usize::MAX.into(),
            ..Default::default()
        };
        assert_eq!(fetch(&mut script).await.0, Err(OFFLINE.to_owned()));
        assert!(script.asked.is_empty());
    }

    /// Files that go on together after a lost connection still take turns, and
    /// one that waits for the phone holds no place.
    #[tokio::test]
    async fn transfers_take_turns_after_a_wait() {
        let run = watch::Sender::new(());
        let (mut patience, stages) = patience(&run);
        let places = patience.places.clone();
        let taken = places.clone().acquire_owned().await.unwrap();
        let mut script = Script {
            fetches: [Err(FetchFailure::Expired), arrived()].into(),
            answers: [PhoneAnswer::Uploaded("/fresh".into())].into(),
            ..Default::default()
        };
        let download = fetch_patiently(&mut script, &mut patience);
        tokio::pin!(download);
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut download)
                .await
                .is_err()
        );
        assert!(stages.lock().unwrap().is_empty(), "no place, no transfer");
        drop(taken);
        assert!(download.await.is_ok());
        assert_eq!(places.available_permits(), 1);
    }

    /// Stopping leaves the transfer under way alone and starts nothing after.
    #[tokio::test]
    async fn a_stopped_run_asks_for_nothing_more() {
        for failure in [FetchFailure::Network, FetchFailure::Expired] {
            let run = watch::Sender::new(());
            let (mut patience, _) = patience(&run);
            let mut script = Script {
                fetches: [Err(failure)].into(),
                stops: Some(run),
                ..Default::default()
            };
            assert!(fetch_patiently(&mut script, &mut patience).await.is_err());
            assert_eq!(script.asked, ["fetch first"]);
            // Nor does it start what only had its turn coming.
            assert!(fetch_patiently(&mut script, &mut patience).await.is_err());
            assert_eq!(script.asked, ["fetch first"]);
        }
    }

    #[test]
    fn files_of_one_name_keep_their_order() {
        let names = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
        assert_eq!(
            names_apart(names(&["scan.pdf", "Scan.pdf", "scan.pdf"]), |_| false),
            ["scan.pdf", "Scan (2).pdf", "scan (3).pdf"]
        );
        // Nothing in the folder is replaced.
        assert_eq!(
            names_apart(names(&["scan.pdf", "scan.pdf"]), |name| name == "scan.pdf"),
            ["scan (2).pdf", "scan (3).pdf"]
        );
        // On Linux another file may differ in capitals alone.
        assert_eq!(
            names_apart(names(&["scan.pdf", "Scan.pdf"]), |name| name == "scan.pdf"),
            ["scan (2).pdf", "Scan.pdf"]
        );
        // The folder is not asked again about names given in this run.
        let asked = std::cell::Cell::new(0);
        names_apart(names(&["scan.pdf"; 50]), |_| {
            asked.set(asked.get() + 1);
            false
        });
        assert_eq!(asked.get(), 50);
    }

    fn document(id: &str, name: &str, path: Option<&Path>) -> Message {
        Message {
            content: Content::Document {
                media: Media {
                    path: path.map(Path::to_path_buf),
                    ..media(Some(&"application/pdf".to_owned()), None, None, None)
                },
                file_name: name.to_owned(),
                pages: None,
                caption: None,
            },
            ..text(id)
        }
    }

    fn text(id: &str) -> Message {
        crate::archive::tests::message(PEER, id, 1_790_000_000, false)
    }

    #[test]
    fn a_saved_file_has_a_name_every_system_takes() {
        for (sent, saved) in [
            ("Report.pdf", "Report.pdf"),
            ("March: draft?.pdf", "March_ draft_.pdf"),
            ("../../etc/passwd.pdf", "passwd.pdf"),
            ("CON.pdf", "_CON.pdf"),
            ("Scan", "Scan.pdf"),
            ("Invoice No. 12", "Invoice No. 12.pdf"),
            ("Invoice 28.12.2026", "Invoice 28.12.2026.pdf"),
            ("Notes.TXT", "Notes.txt"),
        ] {
            assert_eq!(saved_name(&document("a", sent, None)).unwrap(), saved);
        }
        let unnamed = saved_name(&document("a", "...", None)).unwrap();
        assert!(
            unnamed.starts_with("WhatsApp Document 2026-") && unnamed.ends_with(".pdf"),
            "{unnamed}"
        );
        assert_eq!(saved_name(&text("a")), None);
    }

    struct Fixture {
        worker: Worker,
        events: std::sync::mpsc::Receiver<Event>,
        inbox: mpsc::UnboundedReceiver<Command>,
        folder: tempfile::TempDir,
        here: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            let (worker, events, inbox, _) = worker();
            Self {
                worker,
                events,
                inbox,
                folder: tempfile::tempdir().unwrap(),
                here: tempfile::tempdir().unwrap(),
            }
        }

        /// A file on this computer with these bytes.
        fn file(&self, name: &str, bytes: &str) -> PathBuf {
            let path = self.here.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        }

        fn file_message(&self, message: &Message) {
            self.worker.archive.insert_message(message, None).unwrap();
        }

        /// A document whose sender declared these contents.
        fn declared(&self, message: &Message, bytes: &str) {
            use sha2::{Digest, Sha256};
            let mut sent = wa::message::DocumentMessage::default();
            sent.file_sha256 = Some(Sha256::digest(bytes).to_vec());
            let mut raw = wa::Message::default();
            raw.document_message = MessageField::some(sent);
            self.worker
                .archive
                .insert_message(message, Some(&raw.encode_to_vec()))
                .unwrap();
        }

        /// Picks the folder for these messages, as the reader would.
        fn save(&mut self, messages: &[&str]) {
            let messages: Vec<String> = messages.iter().map(|id| (*id).to_owned()).collect();
            let (request, names) = self.worker.prepare_saving(PEER, &messages).unwrap();
            let folder = self.folder.path().to_owned();
            let names = names_apart(names, |name| folder.join(name).exists());
            self.worker
                .save_folder_picked(request, Some((folder, names)));
        }

        /// Runs the copies until none is left.
        async fn settle(&mut self) -> SavingFiles {
            let mut last = self.last().expect("the run was shown");
            while last
                .files
                .iter()
                .any(|file| file.state == SavingState::Copying)
            {
                let command = tokio::time::timeout(Duration::from_secs(5), self.inbox.recv())
                    .await
                    .unwrap()
                    .unwrap();
                self.worker.handle_command(command).await;
                last = self.last().unwrap_or(last);
            }
            last
        }

        fn last(&self) -> Option<SavingFiles> {
            self.events
                .try_iter()
                .filter_map(|event| match event {
                    Event::SavingFiles(saving) => saving.map(|saving| *saving),
                    _ => None,
                })
                .last()
        }

        fn saved(&self) -> Vec<(String, String)> {
            let mut files: Vec<_> = std::fs::read_dir(self.folder.path())
                .unwrap()
                .map(|entry| {
                    let entry = entry.unwrap();
                    (
                        entry.file_name().to_string_lossy().into_owned(),
                        std::fs::read_to_string(entry.path()).unwrap(),
                    )
                })
                .collect();
            files.sort();
            files
        }
    }

    fn pairs(files: &[(&str, &str)]) -> Vec<(String, String)> {
        files
            .iter()
            .map(|(name, bytes)| ((*name).to_owned(), (*bytes).to_owned()))
            .collect()
    }

    #[tokio::test]
    async fn the_selected_files_land_in_one_folder() {
        let mut fixture = Fixture::new();
        for id in ["a", "b", "c", "d", "e"] {
            let path = fixture.file(id, id);
            fixture.file_message(&document(id, "scan.pdf", Some(&path)));
        }
        fixture.file_message(&text("words"));
        std::fs::write(fixture.folder.path().join("scan (2).pdf"), "mine").unwrap();
        fixture.save(&["a", "words", "b", "c", "d", "e"]);
        let end = fixture.settle().await;
        assert!(end.finished());
        assert_eq!((end.saved(), end.files.len()), (5, 5));
        // In the chat's order, whichever was copied first.
        assert_eq!(
            fixture.saved(),
            pairs(&[
                ("scan (2).pdf", "mine"),
                ("scan (3).pdf", "b"),
                ("scan (4).pdf", "c"),
                ("scan (5).pdf", "d"),
                ("scan (6).pdf", "e"),
                ("scan.pdf", "a"),
            ])
        );
        assert!(fixture.worker.saving.run.is_none(), "the run is over");
    }

    /// One file that cannot be had is named, the others are saved, and trying
    /// again fetches only that one.
    #[tokio::test]
    async fn a_missing_file_does_not_hold_up_the_others() {
        let mut fixture = Fixture::new();
        let path = fixture.file("a", "a");
        fixture.file_message(&document("a", "a.pdf", Some(&path)));
        fixture.file_message(&document("b", "b.pdf", None));
        let path = fixture.file("c", "c");
        fixture.file_message(&document("c", "c.pdf", Some(&path)));
        fixture.save(&["a", "b", "c"]);
        let end = fixture.settle().await;
        assert!(end.finished());
        assert_eq!((end.saved(), end.failed()), (2, 1));
        assert_eq!(end.files[1].name, "b.pdf");
        assert!(matches!(&end.files[1].state, SavingState::Failed(reason) if reason == OFFLINE));
        assert_eq!(fixture.saved(), pairs(&[("a.pdf", "a"), ("c.pdf", "c")]));

        // The reader downloaded it from its message meanwhile.
        let path = fixture.file("b", "b");
        fixture
            .worker
            .archive
            .put_media_path_at(PEER, "b", None, Some(&path))
            .unwrap();
        fixture
            .worker
            .handle_command(Command::RetrySavingFiles)
            .await;
        assert!(fixture.settle().await.finished());
        assert_eq!(
            fixture.saved(),
            pairs(&[("a.pdf", "a"), ("b.pdf", "b"), ("c.pdf", "c")])
        );
    }

    /// A download already under way is waited for. It tries only once, so when
    /// it fails the run starts its own.
    #[tokio::test]
    async fn a_download_under_way_is_joined() {
        let mut fixture = Fixture::new();
        for id in ["a", "b"] {
            fixture.file_message(&document(id, &format!("{id}.pdf"), None));
            fixture
                .worker
                .downloads
                .insert((PEER.to_owned(), id.to_owned(), None));
        }
        fixture.save(&["a", "b"]);
        let shown = fixture.last().unwrap();
        assert!(
            shown
                .files
                .iter()
                .all(|file| file.state == SavingState::Downloading)
        );
        let path = fixture.file("a", "a");
        fixture
            .worker
            .downloaded(PEER.to_owned(), "a".to_owned(), None, Ok(path));
        fixture.worker.downloaded(
            PEER.to_owned(),
            "b".to_owned(),
            None,
            Err("the CDN said 503".to_owned()),
        );
        let end = fixture.settle().await;
        assert_eq!(end.files[0].state, SavingState::Saved);
        // Its own attempt found no connection in this test.
        assert_eq!(end.files[1].state, SavingState::Failed(OFFLINE.to_owned()));
        assert_eq!(fixture.saved(), pairs(&[("a.pdf", "a")]));
    }

    /// A file the reader deleted from the download folder is fetched again
    /// rather than reported missing.
    #[tokio::test]
    async fn a_file_deleted_since_is_fetched_again() {
        let mut fixture = Fixture::new();
        let gone = fixture.here.path().join("deleted.pdf");
        fixture.file_message(&document("a", "a.pdf", Some(&gone)));
        fixture
            .worker
            .downloads
            .insert((PEER.to_owned(), "a".to_owned(), None));
        fixture.save(&["a"]);
        let shown = fixture.settle().await;
        assert_eq!(shown.files[0].state, SavingState::Downloading);
        let path = fixture.file("again", "a");
        fixture
            .worker
            .downloaded(PEER.to_owned(), "a".to_owned(), None, Ok(path));
        assert!(fixture.settle().await.finished());
        assert_eq!(fixture.saved(), pairs(&[("a.pdf", "a")]));
    }

    /// Two files of one name came from a chat, and the first was moved before
    /// the second arrived: both messages name one path. Only the second is
    /// there, so the first is not saved as it.
    #[tokio::test]
    async fn another_file_in_its_place_is_not_saved_for_it() {
        let mut fixture = Fixture::new();
        let path = fixture.file("scan.pdf", "second");
        fixture.declared(&document("a", "scan.pdf", Some(&path)), "first");
        fixture.declared(&document("b", "scan.pdf", Some(&path)), "second");
        fixture.save(&["a", "b"]);
        let end = fixture.settle().await;
        // Fetching the first again finds no connection in this test.
        assert_eq!(end.files[0].state, SavingState::Failed(OFFLINE.to_owned()));
        assert_eq!(fixture.saved(), pairs(&[("scan (2).pdf", "second")]));
        assert_eq!(std::fs::read(&path).unwrap(), b"second");
    }

    /// The same in capitals: Windows and macOS keep one file for both names,
    /// Linux two, of which the reader may have changed one.
    #[tokio::test]
    async fn a_name_in_other_capitals_is_the_same_file_where_the_system_says_so() {
        let mut fixture = Fixture::new();
        let path = fixture.file("scan.pdf", "second");
        let moved = path.with_file_name("Scan.pdf");
        fixture.declared(&document("a", "Scan.pdf", Some(&moved)), "first");
        fixture.declared(&document("b", "scan.pdf", Some(&path)), "second");
        fixture.save(&["a", "b"]);
        let end = fixture.settle().await;
        assert!(matches!(end.files[0].state, SavingState::Failed(_)));
        assert_eq!(end.files[1].state, SavingState::Saved);

        let mut fixture = Fixture::new();
        let form = fixture.file("Form.pdf", "one");
        let edited = fixture.file("form.pdf", "filled in");
        if is_same_file(&form, &edited) {
            return;
        }
        fixture.declared(&document("a", "Form.pdf", Some(&form)), "one");
        fixture.declared(&document("b", "form.pdf", Some(&edited)), "as sent");
        fixture.save(&["a", "b"]);
        assert_eq!(fixture.settle().await.saved(), 2);
    }

    /// Deleting the chat ends the run, and a drive that hangs while it is
    /// being stopped does not hold up the next one.
    #[tokio::test]
    async fn a_deleted_chat_or_a_hanging_drive_does_not_block_the_next_run() {
        let mut fixture = Fixture::new();
        fixture.file_message(&document("a", "a.pdf", None));
        fixture.save(&["a"]);
        assert_eq!(fixture.settle().await.failed(), 1);
        fixture.worker.remove_chat(PEER, i64::MAX, false);
        assert!(fixture.worker.saving.run.is_none());

        let mut fixture = Fixture::new();
        let path = fixture.file("b", "b");
        fixture.file_message(&document("b", "b.pdf", Some(&path)));
        fixture.save(&["b"]);
        fixture
            .worker
            .handle_command(Command::StopSavingFiles)
            .await;
        let request = fixture.worker.saving.sequence;
        assert!(fixture.worker.saving.run.is_some(), "its copy is written");
        fixture.worker.saving_stopped(request - 1);
        assert!(fixture.worker.saving.run.is_some());
        fixture.worker.saving_stopped(request);
        assert!(fixture.worker.saving.run.is_none());
    }

    /// The document of an interactive message can take the place as well.
    #[tokio::test]
    async fn an_interactive_document_in_its_place_is_not_saved_for_it() {
        let mut fixture = Fixture::new();
        let path = fixture.file("scan.pdf", "interactive");
        fixture.declared(&document("a", "scan.pdf", Some(&path)), "first");
        let Content::Document {
            media, file_name, ..
        } = document("b", "scan.pdf", Some(&path)).content
        else {
            unreachable!()
        };
        fixture.file_message(&Message {
            content: Content::Interactive {
                text: String::new(),
                card: Some(Box::new(crate::model::InteractiveCard {
                    document: Some(crate::model::InteractiveDocument {
                        media,
                        file_name,
                        pages: None,
                    }),
                    ..Default::default()
                })),
            },
            ..text("b")
        });
        fixture.save(&["a"]);
        assert_eq!(fixture.settle().await.failed(), 1);
        assert!(fixture.saved().is_empty());
    }

    /// Attachments open in place, so a form the reader filled in is saved
    /// filled in, and never fetched again over it.
    #[tokio::test]
    async fn an_edited_file_is_saved_as_it_is() {
        let mut fixture = Fixture::new();
        let path = fixture.file("form.pdf", "filled in");
        fixture.declared(&document("a", "form.pdf", Some(&path)), "as sent");
        fixture.save(&["a"]);
        assert_eq!(fixture.settle().await.saved(), 1);
        assert_eq!(fixture.saved(), pairs(&[("form.pdf", "filled in")]));
        assert_eq!(std::fs::read(&path).unwrap(), b"filled in");
    }

    /// Picking the folder a file was downloaded to does not double it.
    #[tokio::test]
    async fn a_file_already_in_the_folder_is_saved() {
        let mut fixture = Fixture::new();
        let path = fixture.folder.path().join("a.pdf");
        std::fs::write(&path, "a").unwrap();
        fixture.file_message(&document("a", "a.pdf", Some(&path)));
        fixture.save(&["a"]);
        assert_eq!(fixture.settle().await.saved(), 1);
        assert_eq!(fixture.saved(), pairs(&[("a.pdf", "a")]));
    }

    /// A message deleted between the click and the save is still counted.
    #[tokio::test]
    async fn a_message_deleted_meanwhile_is_named() {
        let mut fixture = Fixture::new();
        let path = fixture.file("a", "a");
        fixture.file_message(&document("a", "a.pdf", Some(&path)));
        fixture.save(&["a", "deleted"]);
        let end = fixture.settle().await;
        assert_eq!((end.saved(), end.failed()), (1, 1));
        assert_eq!(end.files[1].name, "This message was deleted");
        assert_eq!(
            end.files[1].state,
            SavingState::Failed(NOT_ARCHIVED.to_owned())
        );
    }

    /// A download from before the chat moved to its phone number counts as
    /// one of the same file, and its failure does not end the run's own.
    #[tokio::test]
    async fn a_download_under_the_privacy_id_is_the_same_file() {
        let mut fixture = Fixture::new();
        let lid = "167650256810092@lid";
        let (lid_jid, peer) = (Worker::jid_of(lid).unwrap(), Worker::jid_of(PEER).unwrap());
        fixture.worker.learn_pair(&lid_jid, &peer);
        fixture.file_message(&document("a", "a.pdf", None));
        let key = |chat: &str| (chat.to_owned(), "a".to_owned(), None);
        fixture.worker.downloads.insert(key(lid));
        fixture.save(&["a"]);
        assert_eq!(fixture.worker.downloads.len(), 1, "no second transfer");
        // Two are under way, however that came about: one may still fail.
        fixture.worker.downloads.insert(key(PEER));
        fixture.worker.saving.run.as_mut().unwrap().files[0].own = true;
        let failed = Err("the CDN said 503".to_owned());
        fixture
            .worker
            .downloaded(lid.to_owned(), "a".to_owned(), None, failed);
        let path = fixture.file("a", "a");
        fixture
            .worker
            .downloaded(PEER.to_owned(), "a".to_owned(), None, Ok(path));
        assert_eq!(fixture.settle().await.saved(), 1);
    }

    /// A new client, as after a change of the proxy, takes over the files that
    /// waited for the old one.
    #[tokio::test]
    async fn files_go_on_with_a_new_client() {
        let mut fixture = Fixture::new();
        fixture.file_message(&document("a", "a.pdf", None));
        let key = (PEER.to_owned(), "a".to_owned(), None);
        fixture.worker.downloads.insert(key);
        fixture.save(&["a"]);
        let run = fixture.worker.saving.run.as_mut().unwrap();
        run.files[0].own = true;
        let old = run.going.subscribe();
        fixture.worker.saving_client_changed();
        assert!(old.has_changed().is_err(), "the old download gives up");
        fixture.events.try_iter().for_each(drop);
        fixture.worker.downloaded(
            PEER.to_owned(),
            "a".to_owned(),
            None,
            Err(OFFLINE.to_owned()),
        );
        let seen: Vec<_> = fixture
            .events
            .try_iter()
            .filter(|event| matches!(event, Event::Media { .. }))
            .collect();
        assert_eq!(seen.len(), 2, "it was started again, and then failed");
    }

    /// A copy that was being written when the run was stopped is counted.
    #[tokio::test]
    async fn stopping_waits_for_the_copy_being_written() {
        let mut fixture = Fixture::new();
        let path = fixture.file("a", "a");
        fixture.file_message(&document("a", "a.pdf", Some(&path)));
        fixture.file_message(&document("b", "b.pdf", None));
        fixture
            .worker
            .downloads
            .insert((PEER.to_owned(), "b".to_owned(), None));
        fixture.save(&["a", "b"]);
        fixture
            .worker
            .handle_command(Command::StopSavingFiles)
            .await;
        assert!(fixture.worker.saving.run.is_some());
        let command = fixture.inbox.recv().await.unwrap();
        fixture.events.try_iter().for_each(drop);
        fixture.worker.handle_command(command).await;
        let said: Vec<_> = fixture.events.try_iter().collect();
        assert!(matches!(
            &said[..],
            [Event::SavingFiles(Some(saving)), Event::SavingFiles(None)]
                if saving.saved() == 1 && saving.files[1].state == SavingState::Waiting
        ));
        assert_eq!(fixture.saved(), pairs(&[("a.pdf", "a")]));
        assert!(fixture.worker.saving.run.is_none());
    }

    /// Files waiting for the phone leave their places to the next ones.
    #[tokio::test]
    async fn waiting_for_the_phone_does_not_block_the_rest() {
        let mut fixture = Fixture::new();
        let ids: Vec<String> = (0..12).map(|n| format!("m{n:02}")).collect();
        for id in &ids {
            fixture.file_message(&document(id, &format!("{id}.pdf"), None));
            fixture
                .worker
                .downloads
                .insert((PEER.to_owned(), id.clone(), None));
        }
        fixture.save(&ids.iter().map(String::as_str).collect::<Vec<_>>());
        let count = |fixture: &Fixture, wanted: SavingState| {
            let run = fixture.worker.saving.run.as_ref().unwrap();
            run.files.iter().filter(|file| file.state == wanted).count()
        };
        assert_eq!(count(&fixture, SavingState::Downloading), TRANSFERS);
        for index in 0..ids.len() {
            fixture
                .worker
                .saving_stage(1, index, SavingState::AskingPhone);
        }
        assert_eq!(count(&fixture, SavingState::AskingPhone), UNDER_WAY);
        assert_eq!(count(&fixture, SavingState::Downloading), 0);
        // What an earlier run left behind is no news about this one.
        fixture.worker.saving_stage(7, 0, SavingState::Downloading);
        assert_eq!(count(&fixture, SavingState::Downloading), 0);
    }

    #[tokio::test]
    async fn cancelling_the_picker_saves_nothing_and_another_run_can_start() {
        let mut fixture = Fixture::new();
        fixture.file_message(&document("a", "a.pdf", None));
        let ids = ["a".to_owned()];
        let (request, _) = fixture.worker.prepare_saving(PEER, &ids).unwrap();
        assert!(
            fixture.worker.prepare_saving(PEER, &ids).is_none(),
            "one picker at a time"
        );
        fixture.worker.save_folder_picked(request, None);
        assert!(fixture.last().is_none());
        assert!(fixture.worker.prepare_saving(PEER, &ids).is_some());
        // The first picker's answer no longer counts.
        let folder = fixture.folder.path().to_owned();
        fixture
            .worker
            .save_folder_picked(request, Some((folder, vec!["a.pdf".to_owned()])));
        assert!(fixture.last().is_none());
    }

    #[tokio::test]
    async fn stopping_ends_the_run_and_tells_the_window() {
        let mut fixture = Fixture::new();
        fixture.file_message(&document("a", "a.pdf", None));
        fixture
            .worker
            .downloads
            .insert((PEER.to_owned(), "a".to_owned(), None));
        fixture.save(&["a"]);
        let going = fixture
            .worker
            .saving
            .run
            .as_ref()
            .unwrap()
            .going
            .subscribe();
        fixture.events.try_iter().for_each(drop);
        fixture
            .worker
            .handle_command(Command::StopSavingFiles)
            .await;
        assert!(matches!(
            fixture.events.try_iter().last(),
            Some(Event::SavingFiles(None))
        ));
        assert!(fixture.worker.saving.run.is_none());
        assert!(going.has_changed().is_err(), "its downloads hear of it");
        let path = fixture.file("a", "a");
        fixture
            .worker
            .downloaded(PEER.to_owned(), "a".to_owned(), None, Ok(path));
        assert!(fixture.saved().is_empty());
    }
}

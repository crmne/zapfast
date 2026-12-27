//! Channel bridge between the UI and asynchronous runtime.
//!
//! A dedicated tokio runtime owns the WhatsApp connection, archive, and media
//! work. Commands and events cross channels, and events wake the UI.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use crate::model::{
    Chat, ChatActivity, ChatId, Contact, Content, Gif, GifError, GifPage, Message, PollDraft,
    StatusUpdate, StickerPack, StorageStats,
};
use crate::paths::AccountDirs;

pub(crate) mod picture_edit;

// Re-exported so the picker can detect pasted Signal pack links.
mod read_sync;
pub(crate) mod sticker_import;
mod sticker_maker;
pub(crate) mod sticker_store;
mod worker;
pub(crate) use worker::whatsapp_video_mime;
pub use worker::{PINNED_CHATS, PLUS_PINNED_CHATS, host_owned_presence};

/// Result of a deletion request, without protocol errors crossing the bridge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageRemovalOutcome {
    Accepted,
    /// The library cannot establish whether the write was accepted.
    Uncertain,
}

/// Phone-link state.
#[derive(Clone, Debug, PartialEq)]
pub enum LinkStatus {
    Starting,
    /// Waiting for QR scanning or pairing-code acceptance.
    Unlinked {
        qr: Option<String>,
        pair_code: Option<String>,
        pairing_phone: Option<String>,
    },
    Connecting,
    Connected,
    /// Connection dropped and automatic reconnection is active.
    Disconnected {
        reason: String,
    },
    /// Device unlinked by the phone.
    LoggedOut,
    Failed(String),
    /// The archive's key is gone for good, rather than the keyring being
    /// locked or unavailable, which trying again can fix.
    KeyLost(String),
}

impl LinkStatus {
    pub fn is_connected(&self) -> bool {
        matches!(self, Self::Connected)
    }

    /// Stable, non-sensitive description suitable for the desktop log.
    pub(crate) fn log_label(&self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Unlinked { .. } => "unlinked",
            Self::Connecting => "connecting",
            Self::Connected => "connected",
            Self::Disconnected { .. } => "disconnected",
            Self::LoggedOut => "logged out",
            Self::Failed(_) => "failed",
            Self::KeyLost(_) => "archive key lost",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::LinkStatus;

    /// Quitting stops waiting for a runtime still busy at the deadline,
    /// and waits for one that ends in time.
    #[test]
    fn quitting_waits_for_the_runtime_only_until_the_deadline() {
        use std::time::{Duration, Instant};
        let (release, held) = std::sync::mpsc::channel::<()>();
        let (mut busy, _) = super::Backend::detached();
        busy.thread = Some(std::thread::spawn(move || {
            let _ = held.recv();
        }));
        assert!(!busy.wait_for_shutdown(Instant::now() + Duration::from_millis(50)));
        release.send(()).unwrap();

        let (mut done, _) = super::Backend::detached();
        done.thread = Some(std::thread::spawn(|| {}));
        assert!(done.wait_for_shutdown(Instant::now() + Duration::from_secs(60)));
        let (mut never_started, _) = super::Backend::detached();
        assert!(never_started.wait_for_shutdown(Instant::now()));
    }

    #[test]
    fn backend_waits_for_window_acknowledgement_before_touching_storage() {
        let directory = tempfile::tempdir().unwrap();
        let dirs = crate::paths::AppDirs::under(directory.path());
        let mut backend = super::Backend::spawn(
            dirs.as_account(),
            crate::i18n::Locale::default(),
            super::Waker::default(),
        );
        assert!(!dirs.session_db().exists());
        assert!(!dirs.archive_db().exists());
        // Closing before a first frame must cancel startup without connecting
        // or hanging while joining the waiting worker.
        backend.shutdown();
        assert!(!dirs.session_db().exists());
        assert!(!dirs.archive_db().exists());
    }

    #[test]
    fn link_logs_redact_pairing_credentials() {
        let qr = "qr-payload-that-links-an-account";
        let code = "12345678";
        let phone = "573001234567";
        let status = LinkStatus::Unlinked {
            qr: Some(qr.into()),
            pair_code: Some(code.into()),
            pairing_phone: Some(phone.into()),
        };

        // The previous Debug formatting leaked every field into zapfast.log.
        let previous = format!("link: {status:?}");
        assert!(previous.contains(qr));
        assert!(previous.contains(code));
        assert!(previous.contains(phone));

        let current = format!("link: {}", status.log_label());
        assert_eq!(current, "link: unlinked");
        assert!(!current.contains(qr));
        assert!(!current.contains(code));
        assert!(!current.contains(phone));
    }
}

/// Oldest loaded message timestamp and id used as a page boundary.
pub type PageKey = (i64, String);

#[derive(Clone, Debug)]
pub struct CreatedPoll {
    pub id: String,
    pub secret: Vec<u8>,
    pub creator: String,
    pub recipients: Vec<String>,
}

/// An attachment's place in its chat's line of sends.
#[derive(Debug)]
pub struct SendTurn {
    /// Resolved once the attachment has gone out or failed, so the next one
    /// may follow it.
    pub done: tokio::sync::oneshot::Sender<()>,
    /// The linked session it was staged in: after a sign-out it is dropped,
    /// never archived or sent from the account linked next.
    pub generation: u64,
    /// Settles this attachment's send against the reader's cancel.
    pub gate: crate::model::UploadGate,
}

/// A sticker read, checked and copied into the media cache off the worker,
/// ready for its bubble.
#[derive(Debug)]
pub struct PreparedSticker {
    pub bytes: Vec<u8>,
    /// SHA-256 of `bytes`: the hash WhatsApp's upload reports, known before it.
    pub sha256: Vec<u8>,
    pub file: PathBuf,
    pub animated: bool,
    pub width: u32,
    pub height: u32,
    /// A favorite's sound, uploaded and attached with the sticker.
    pub sound: Option<crate::backend::sticker_store::SavedSound>,
}

/// A sticker as clicked: its chat, id, time, quote and place in the chat's
/// sticker line, all fixed before it is read from disk.
#[derive(Debug)]
pub struct StickerPick {
    pub chat: ChatId,
    pub id: String,
    pub timestamp: i64,
    pub quote: Option<(
        whatsapp_rust::prelude::wa::ContextInfo,
        crate::model::Quoted,
    )>,
    pub turn: SendTurn,
    pub previous: Option<tokio::sync::oneshot::Receiver<()>>,
}

/// An audio sticker's sound a favorite is downloading before it can be saved.
#[derive(Debug)]
pub struct PendingFavorite {
    /// The picture the person favorited.
    pub source: PathBuf,
    /// Its content hash, the identity of the favorite the download serves.
    pub hash: String,
    /// This request's claim on that favorite. A later change or request
    /// replaces it, so a download that finishes late is discarded.
    pub token: Arc<()>,
    pub mime: String,
    pub seconds: Option<u32>,
    /// When the person asked for the favorite, in Unix milliseconds.
    pub requested_at: i64,
}

#[derive(Debug)]
pub enum Command {
    FetchBlocklist,
    SetBlocked {
        chat: ChatId,
        blocked: bool,
    },
    /// Internal replies from the library, bound to the requesting session.
    BlocklistFetched {
        generation: u64,
        result: Result<Vec<ChatId>, ()>,
    },
    BlockedSet {
        generation: u64,
        chat: ChatId,
        blocked: bool,
        result: Result<(), ()>,
    },
    RefreshPoll {
        chat: ChatId,
        message: String,
    },
    PollHistoryFailed {
        chat: ChatId,
        message: String,
        requested: std::time::Instant,
    },
    CreatePoll {
        chat: ChatId,
        draft: PollDraft,
    },
    PollCreated {
        chat: ChatId,
        draft: PollDraft,
        result: Result<CreatedPoll, String>,
    },
    VotePoll {
        chat: ChatId,
        message: String,
        choices: Vec<usize>,
    },
    PollVoted {
        chat: ChatId,
        message: String,
        choices: Vec<usize>,
        at: i64,
        result: Result<String, String>,
    },
    PollDecoded {
        vote: crate::archive::PollVote,
        choices: Option<Vec<usize>>,
    },
    SendText {
        chat: ChatId,
        text: String,
        quoting: Option<crate::model::ReplyTarget>,
        mentions: Vec<String>,
        /// A preview built here for the first link in `text`.
        preview: Option<crate::model::ComposedPreview>,
    },
    /// Reads the page behind a link in the composer; answered by
    /// [`Event::LinkPreview`]. A newer request replaces an unfinished one.
    FetchLinkPreview {
        url: String,
    },
    SendLocation {
        chat: ChatId,
        latitude: f64,
        longitude: f64,
        quoting: Option<crate::model::ReplyTarget>,
    },
    /// Sends a contact card for `contact`, named `name`, to `chat`.
    SendContact {
        chat: ChatId,
        contact: ChatId,
        name: String,
    },
    ReplyInteractive {
        chat: ChatId,
        message: String,
        button: usize,
        choice: Option<usize>,
    },
    /// Forwards archived messages to each chat in `to_chats`, oldest first.
    /// The whole batch is refused when it names more chats than
    /// [`forward_limit`](crate::model::forward_limit) allows for these messages.
    Forward {
        from_chat: ChatId,
        messages: Vec<String>,
        to_chats: Vec<ChatId>,
    },
    /// Asks how many chats these messages may be forwarded to at once,
    /// answered with [`Event::ForwardLimit`].
    ForwardLimit {
        from_chat: ChatId,
        messages: Vec<String>,
    },
    /// Updates our typing state in a chat.
    Composing {
        chat: ChatId,
        composing: bool,
    },
    SetChatExportAllowed(bool),
    ExportChat {
        request: u64,
        chat: ChatId,
        include_media: bool,
    },
    CancelChatExport,
    ChatExportTarget {
        request: u64,
        include_media: bool,
        target: Option<PathBuf>,
    },
    ChatExportProgress {
        request: u64,
        counts: crate::archive::chat_export::Counts,
    },
    ChatExportFinished {
        request: u64,
        result: Result<Option<(PathBuf, crate::archive::chat_export::Counts)>, String>,
    },
    /// Stores the open chat's unsent text, so it survives a restart.
    SaveDraft {
        chat: ChatId,
        text: String,
    },
    /// Marks a visible chat read and optionally sends receipts.
    MarkRead {
        chat: ChatId,
        receipts: bool,
    },
    /// Marks a chat with nothing pending as unread, here and on the phone.
    MarkUnread(ChatId),
    /// Follows one of our group messages' receipts while "Message info" is
    /// open, or stops following with `None`.
    WatchReceipts(Option<(ChatId, String)>),
    /// Result of a private read-state update to the other linked devices.
    ReadSyncFinished {
        chat: ChatId,
        through: i64,
        success: bool,
    },
    /// Result of an unread mark sent to the other linked devices, keyed by
    /// when the mark was made.
    UnreadSyncFinished {
        chat: ChatId,
        marked_at: i64,
        success: bool,
    },
    /// Loads archived chat messages before an optional boundary.
    LoadChat {
        chat: ChatId,
        before: Option<PageKey>,
    },
    /// Asks for one chat's active pins, for the line under its header.
    LoadPins(ChatId),
    /// Requests messages before the archive's earliest message. `explicit`
    /// marks a request the reader made by scrolling to the top: only those
    /// report a phone that did not answer, since automatic requests (short
    /// or empty chats) are often legitimately left unanswered.
    FetchOlder {
        chat: ChatId,
        explicit: bool,
    },
    /// Requests phone history immediately before an archived message to repair
    /// gaps or ordering inside an already loaded conversation.
    ReloadHistory {
        chat: ChatId,
        message: String,
    },
    /// Whether the background may fetch older history, and the chat the reader
    /// has open, so it is asked for its older messages first.
    SetHistoryPrefetch {
        on: bool,
        focused: Option<ChatId>,
    },
    /// A page of the chat's photos and playable videos, answered by
    /// `Event::ChatMedia`. `None` asks for the newest page; `around` centres it
    /// on one message, so a viewer opened on a photo older than the newest
    /// page still has an album to step through. Any view that lists a chat's
    /// photos and clips (the viewer's album, a chat's media panel) asks this
    /// way and tells its answer apart by `chat` and `around`.
    LoadChatMedia {
        chat: ChatId,
        around: Option<String>,
    },
    Download {
        /// Asked for by the reader: no size limit, a deadline that grows
        /// with the file.
        manual: bool,
        card: Option<usize>,
        chat: ChatId,
        message: String,
    },
    /// Downloads a motion photo's clip.
    DownloadMotion {
        chat: ChatId,
        message: String,
    },
    /// Requests a profile picture; `full` selects the info-dialog size.
    /// `force` asks WhatsApp even when the cached copy is still fresh.
    FetchAvatar {
        id: String,
        full: bool,
        force: bool,
    },
    /// Loads archived messages from `id` through the current page.
    LoadUntil {
        chat: ChatId,
        id: String,
        before: PageKey,
    },
    /// Searches visible archived message text.
    SearchMessages {
        query: String,
    },
    /// Searches one chat, optionally inside a Unix-second day range, for at
    /// most `limit` of its newest matches.
    SearchChatMessages {
        chat: ChatId,
        query: String,
        from: Option<i64>,
        until: Option<i64>,
        limit: usize,
        /// Comes back with the answer, so a late one is told apart.
        request: u64,
    },
    /// Stars or unstars one archived message.
    SetStar {
        chat: ChatId,
        message: String,
        starred: bool,
    },
    /// Asks for the starred messages.
    LoadStarred,
    /// Result of a star or unstar request.
    Starred {
        chat: ChatId,
        message: String,
        starred: bool,
        /// Which attempt this answer belongs to. A later click or a phone
        /// update wins, and this answer is ignored.
        generation: u64,
        /// The account that asked. A request that outlives its account must
        /// not write the next one, whose generations start over.
        session: u64,
        result: Result<(), String>,
    },
    /// Lists one chat's pictures, videos, documents and links for the info
    /// panel. `request` comes back with the answer, so a late answer to an
    /// earlier request is told apart from the one being waited for.
    ListChatShared {
        chat: ChatId,
        request: u64,
    },
    /// Creates an archive chat before its first message is sent.
    EnsureChat {
        chat: ChatId,
        name: String,
    },
    /// Internal: the id a phone-history request went out under, which the
    /// phone's answer names. `serial` is the worker's number for the request.
    OlderSent {
        chat: ChatId,
        serial: u64,
        request: String,
    },
    /// Internal result for a failed phone-history request.
    OlderFailed {
        chat: ChatId,
        serial: u64,
        error: String,
    },
    /// Internal group-metadata failure.
    GroupInfoFailed {
        chat: ChatId,
        request_generation: u64,
        /// Whether the server refusal is permanent.
        permanent: bool,
    },
    EditText {
        chat: ChatId,
        id: String,
        text: String,
        mentions: Vec<String>,
    },
    /// Internal: the id an edit sent from here went out under.
    EditSent {
        chat: ChatId,
        id: String,
        edit: String,
        session: u64,
    },
    /// Internal: WhatsApp's answer to an edit sent from here. The archive
    /// takes the new text only once WhatsApp accepts it.
    EditSettled {
        chat: ChatId,
        id: String,
        /// Orders edits sent from here, so a late answer to an older one
        /// cannot replace a newer one.
        generation: u64,
        /// The new text as it was typed, to hand back if it is refused.
        text: String,
        accepted: Result<(crate::model::Content, Vec<crate::model::MentionRef>), String>,
    },
    Revoke {
        chat: ChatId,
        id: String,
    },
    /// Internal: WhatsApp accepted our revoke of `id`, so its cached `files`
    /// and original protobuf may go.
    RevokeAccepted {
        chat: ChatId,
        id: String,
        files: Vec<std::path::PathBuf>,
    },
    /// Internal: WhatsApp refused our revoke of `id`; `restore` is the
    /// content (and edited flag) it showed before.
    RevokeFailed {
        chat: ChatId,
        id: String,
        restore: Option<(crate::model::Content, bool)>,
        error: String,
    },
    DeleteLocal {
        chat: ChatId,
        id: String,
    },
    /// Completion of the account's deletion sync, before removing our copy.
    MessageDeletedForMe {
        generation: u64,
        chat: ChatId,
        id: String,
        outcome: MessageRemovalOutcome,
    },
    /// Selects files with the desktop picker for the composer. `documents`
    /// stages them to go as documents, pictures included.
    PickFiles {
        chat: ChatId,
        documents: bool,
    },
    /// Sends files with the caption on the first.
    SendFiles {
        chat: ChatId,
        paths: Vec<PathBuf>,
        /// Sends every file as a document with its original bytes, instead
        /// of turning pictures, videos and audio into media messages.
        documents: bool,
        /// Sends the one supported photo or video as a WhatsApp view-once
        /// message.
        view_once: bool,
        caption: Option<String>,
        mentions: Vec<String>,
        /// The message the first file replies to.
        quoting: Option<crate::model::ReplyTarget>,
    },
    /// Sends a clipboard image as straight-alpha RGBA.
    SendImage {
        chat: ChatId,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        /// Sends this pasted picture as a WhatsApp view-once message.
        view_once: bool,
        caption: Option<String>,
        mentions: Vec<String>,
        quoting: Option<crate::model::ReplyTarget>,
    },
    /// Syncs chat mute state. `Some(0)` is indefinite and `None` unmutes.
    SetMuted(ChatId, Option<i64>),
    /// Locks or unlocks a chat (the locked folder).
    SetLocked(ChatId, bool),
    /// Creates a label; the worker owns the clock for its id.
    CreateLabel {
        name: String,
        color_hex: String,
    },
    /// Renames and recolours a label.
    UpdateLabel {
        id: String,
        name: String,
        color_hex: String,
    },
    /// Deletes a label and takes it off every chat.
    DeleteLabel(String),
    /// Replaces the labels of one chat.
    SetChatLabels {
        chat: ChatId,
        labels: Vec<String>,
    },
    /// Normalizes, encodes, and sends mono 48 kHz push-to-talk audio.
    SendVoice {
        chat: ChatId,
        samples: Vec<f32>,
        quoting: Option<crate::model::ReplyTarget>,
    },
    /// Places a 1:1 call, or starts a call in a group for a group chat, offering video from the
    /// first frame when asked.
    ///
    /// `generation` is the one the window already drew the call under, and `cancel` is set when
    /// the reader hangs up before the offer has gone out, so the peer is never rung for it.
    StartCall {
        chat: ChatId,
        video: bool,
        generation: u64,
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    },
    /// Joins a call link by its token, with video for a video call's link. `generation` and
    /// `cancel` are what [`Command::StartCall`] carries.
    JoinCallLink {
        token: String,
        video: bool,
        generation: u64,
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    },
    /// Answers the ringing incoming call with the real `<accept>`.
    AnswerCall,
    /// Declines the ringing incoming call with the real `<reject>`.
    DeclineCall,
    /// Ends the current call.
    HangupCall,
    /// Mutes or unmutes the current call's microphone through the engine.
    SetCallMuted(bool),
    /// Silences the call's speaker here, or lets it play again; the peer is not told.
    SetCallSpeakerMuted(bool),
    /// Turns the current call's camera on or off.
    SetCallCamera(bool),
    /// Rebinds the current call's microphone; `None` is the system default.
    SetCallMicrophone(Option<String>),
    /// Rebinds the current call's speaker; `None` is the system default.
    SetCallSpeaker(Option<String>),
    /// Switches the current call's camera node.
    SetCallCameraDevice(Option<String>),
    /// Lists the microphones, speakers and cameras the call screen offers.
    RefreshCallDevices,
    /// Reads the account's call entries for the Calls page.
    LoadCallLog,
    /// Clears this account’s Calls page on this computer, not its chat entries.
    ClearCallLog {
        through: i64,
        session: u64,
    },
    /// Reads the account's status updates for the Updates page.
    LoadStatuses,
    /// Posts a text status, painted on `background` (0xAARRGGBB). `attempt`
    /// comes back with the answer.
    SendStatusText {
        attempt: u64,
        text: String,
        background: u32,
        repost: bool,
    },
    /// Posts a picture status, `path` pointing at the picture; `caption` rides
    /// along with it.
    SendStatusImage {
        attempt: u64,
        path: PathBuf,
        caption: Option<String>,
        repost: bool,
    },
    /// Posts a clip status, `path` pointing at the clip; `caption` rides along
    /// with it.
    SendStatusVideo {
        attempt: u64,
        path: PathBuf,
        caption: Option<String>,
        repost: bool,
    },
    /// Picks a picture for a status post with the desktop picker; `token`
    /// comes back with the answer, so a late pick cannot fill a newer draft.
    PickStatusImage {
        token: u64,
    },
    /// Picks a clip for a status post, with the same token as a picture.
    PickStatusVideo {
        token: u64,
    },
    /// Marks one status viewed here and, when `receipts`, tells WhatsApp.
    MarkStatusViewed {
        id: String,
        sender: String,
        receipts: bool,
    },
    /// Downloads a status's picture or video from the post's stored
    /// protobuf: a video once the viewer shows it, either one again after a
    /// failure.
    FetchStatusMedia {
        id: String,
    },
    /// Deletes one of our own status posts for everyone who could see it.
    DeleteStatus {
        id: String,
    },
    /// Sends `text` to the poster of status `id` as a direct message that
    /// quotes the post. Only ever sent for a reply the person typed.
    ReplyToStatus {
        id: String,
        sender: ChatId,
        text: String,
        /// A picture or sticker the person picked to ride with the reply. It
        /// goes as the reply's own message, with the post's quote on it.
        media: Option<PathBuf>,
    },
    /// Sends the sticker at `path` to the poster of status `id` as a direct
    /// message that quotes the post, like a picture reply. Only ever sent for
    /// a sticker the person picked in the viewer's reply bar.
    ReplyToStatusSticker {
        id: String,
        sender: ChatId,
        path: PathBuf,
    },
    /// Likes status `id`, which WhatsApp carries as a reaction on the post.
    /// Only ever sent for a heart the person tapped.
    LikeStatus {
        id: String,
        sender: ChatId,
        /// True fills the heart, false takes it back.
        liking: bool,
        /// The emoji to send, or empty for WhatsApp's own like.
        emoji: String,
    },
    /// Internal: the like on status `id` went out, or `error` says why not.
    StatusLiked {
        session: u64,
        id: String,
        liking: bool,
        /// The emoji the like carried, empty for WhatsApp's own.
        emoji: String,
        error: Option<String>,
    },
    /// Internal: the like on `id` left with stanza `sent`, or `sent` says why
    /// it did not. The heart waits for the server's ack of that stanza.
    StatusLikeSent {
        session: u64,
        id: String,
        liking: bool,
        /// The emoji the like carried, empty for WhatsApp's own.
        emoji: String,
        sent: Result<String, String>,
    },
    /// Internal: our post `id` was deleted for everyone, or `error` says why
    /// it was not.
    StatusDeleted {
        session: u64,
        id: String,
        error: Option<String>,
    },
    /// Internal: a status we posted went out, under `session`.
    StatusPosted {
        session: u64,
        attempt: u64,
        id: String,
        content: Content,
        background: Option<u32>,
    },
    /// Internal: a status picture or video finished downloading, or failed,
    /// under `session`.
    StatusDownloaded {
        session: u64,
        id: String,
        result: Result<PathBuf, String>,
    },
    /// Internal: posting a status failed, under `session`.
    StatusFailed {
        session: u64,
        attempt: u64,
        error: String,
    },
    /// Sends a played receipt for a voice message.
    MarkPlayed {
        chat: ChatId,
        message: String,
        sender: String,
        receipts: bool,
    },
    /// Sends a WebP sticker.
    SendSticker {
        chat: ChatId,
        path: PathBuf,
        quoting: Option<crate::model::ReplyTarget>,
    },
    /// Saves a sticker file.
    SaveSticker {
        path: PathBuf,
    },
    /// Internal: the phone received one favorite change, or refused it.
    FavoritePushed {
        hash: String,
        updated_at: i64,
        result: Result<Vec<u8>, String>,
    },
    /// Internal: every queued favorite change was sent.
    FavoritesPushed,
    /// Internal: the one-time replay of the phone's favorites finished.
    FavoritesRecovered {
        complete: bool,
    },
    /// Internal: the one-time replay of the phone's contacts, for the first
    /// names saved before ZapFast kept them, finished.
    FirstNamesRecovered {
        complete: bool,
    },
    /// Internal: the names of bot chats, from their profiles; `failed` when
    /// the query failed and should be asked again on the next connection.
    BotNames {
        generation: u64,
        names: Vec<(String, String)>,
        failed: bool,
    },
    /// Internal: Muse's name from its A/B prop, for its chat while unnamed;
    /// `None` when the prop did not come, to be asked again.
    MuseName {
        generation: u64,
        id: String,
        name: Option<String>,
    },
    /// Internal: the one-time replay of the phone's stars, for those made
    /// before ZapFast followed them, finished.
    StarsRecovered {
        complete: bool,
    },
    /// Internal: the replay of `regular_high` for Muse/WASA bot root secrets
    /// finished.
    WasaRootsRecovered {
        generation: u64,
        complete: bool,
    },
    /// Internal: a favorite from the phone finished downloading.
    FavoriteFetched {
        hash: String,
        /// The account the download belongs to.
        session: u64,
        result: Result<PathBuf, String>,
    },
    /// Takes a sticker out of Recent here and on the phone.
    RemoveRecentSticker {
        path: PathBuf,
    },
    /// Removes a saved sticker.
    ForgetSticker {
        path: PathBuf,
    },
    /// Imports a pack from a signal.art link.
    ImportStickerUrl {
        url: String,
    },
    /// Selects and imports a .wastickers or zip archive.
    PickStickerArchive,
    /// Asks for an audio file to use as a notification sound, copied under
    /// `root` (`sounds::settings_root`, in the app's state folder).
    PickNotificationSound {
        mention: bool,
        root: std::path::PathBuf,
    },
    /// Copies a message (`false`) or mention (`true`) sound that names a
    /// file of the person's own under `root`, answered with
    /// `Event::SoundAdopted`.
    AdoptSound {
        mention: bool,
        from: std::path::PathBuf,
        root: std::path::PathBuf,
    },
    /// Copies the chats' own sounds that name a file of the person's own,
    /// once at startup and off its path.
    AdoptChatSounds,
    /// The copies `AdoptChatSounds` made: the chat, the file it named, and
    /// the copy.
    ChatSoundsAdopted(Vec<(ChatId, std::path::PathBuf, std::path::PathBuf)>),
    /// Stores a chat's own notification sound.
    SetChatSound {
        chat: ChatId,
        sound: Option<crate::settings::NotificationSound>,
    },
    /// Asks for an audio file for one chat's notifications.
    PickChatSound(ChatId),
    /// Stores a chat's own voice message speed.
    SetChatVoiceSpeed {
        chat: ChatId,
        speed: Option<f32>,
    },
    /// Changes a chat's disappearing-message timer; `0` turns it off.
    SetDisappearingTimer {
        chat: ChatId,
        seconds: u32,
    },
    /// Internal: a disappearing-timer change went out. `Ok` carries the sent
    /// message's id and setting time, whose server ack decides whether the
    /// timer is written. `session` identifies the account this completion
    /// belongs to.
    TimerSet {
        chat: ChatId,
        session: u64,
        seconds: u32,
        result: Result<(String, i64), String>,
    },
    /// Asks for a folder for new downloads.
    PickDownloadFolder,
    /// Asks for a wallpaper image and copies it into the state directory.
    PickWallpaperImage,
    /// Deletes the copied wallpaper image.
    RemoveWallpaperImage,
    /// Changes our display name and About text; `None` keeps the current one.
    SetProfile {
        name: Option<String>,
        about: Option<String>,
    },
    /// Asks for a picture and makes it our profile picture.
    PickProfilePicture,
    /// Internal: a picked picture, cropped and encoded as JPEG.
    SetProfilePicture(Vec<u8>),
    /// Renames a group on WhatsApp, for everyone in it.
    SetGroupName {
        chat: ChatId,
        name: String,
    },
    /// Changes a group's description on WhatsApp; empty removes it.
    SetGroupDescription {
        chat: ChatId,
        description: String,
    },
    /// Asks for a picture and makes it the group's photo.
    PickGroupPicture(ChatId),
    /// Sets the group's photo to a JPEG, or removes it with `None`.
    SetGroupPicture {
        chat: ChatId,
        jpeg: Option<Vec<u8>>,
    },
    /// Asks for a picture for a group being created, and answers with
    /// `Event::NewGroupPicture`: cropped and encoded as a group photo is.
    PickNewGroupPicture,
    /// Creates a group with us as its admin, answered by `Event::GroupCreated`.
    /// `members` are canonical chat ids; `picture` a staged JPEG from
    /// `PickNewGroupPicture`, set once the group exists.
    CreateGroup {
        request: u64,
        subject: String,
        members: Vec<ChatId>,
        picture: Option<std::path::PathBuf>,
    },
    /// Internal: WhatsApp answered `CreateGroup`.
    GroupCreated {
        request: u64,
        result: Result<CreatedGroup, crate::new_group::CreateFailure>,
        picture: Option<std::path::PathBuf>,
    },
    /// Asks for a group's invite link, answered by `Event::GroupInviteLink`;
    /// `reset` revokes the old link first, for admins.
    GroupInviteLink {
        chat: ChatId,
        reset: bool,
    },
    /// Adds people to a group, answered by `Event::GroupMembersAdded`.
    /// `members` are canonical chat ids.
    AddGroupMembers {
        chat: ChatId,
        members: Vec<ChatId>,
    },
    /// Changes one of a group's permissions, for its admins: `members`
    /// true lets every member (for approval, turns it on).
    SetGroupPermission {
        chat: ChatId,
        permission: crate::group_admin::Permission,
        members: bool,
    },
    /// Makes a member an admin, dismisses one, or removes them.
    ChangeGroupMember {
        chat: ChatId,
        member: ChatId,
        change: crate::group_admin::MemberChange,
    },
    /// Internal: WhatsApp answered one of the group management commands.
    GroupManaged {
        chat: ChatId,
        answer: GroupAnswer,
    },
    /// Internal: WhatsApp answered a change to a group's name, photo or
    /// timer. `session` is the account session the change was sent under; a
    /// completion from a departed session is discarded.
    GroupEdited {
        chat: ChatId,
        edit: GroupEdit,
        session: u64,
        result: Result<(), String>,
    },
    /// Internal: the server accepted a profile change. `session` is the
    /// account session it was sent under; a departed session's is discarded.
    ProfileSaved {
        session: u64,
        name: Option<String>,
        about: Option<String>,
        picture: bool,
    },
    /// Where new downloads go; `None` is the cache.
    SetDownloadFolder(Option<std::path::PathBuf>),
    /// The microphone, speaker and camera picked in Settings, for the calls this account makes
    /// and answers from now on. A call already up keeps the devices it has.
    SetPreferredDevices(crate::settings::DevicePreferences),
    /// Whether archived chats stay archived when a new message arrives or is
    /// sent; when not, a new message unarchives the chat here.
    SetKeepChatsArchived(bool),
    /// Whether statuses are kept past a delete or their 24 hours, and for how
    /// many days.
    SetStatusKeep(crate::settings::StatusKeep),
    /// The machine woke up from sleep: a link open across it can still look
    /// established while nothing arrives, so reconnect it now.
    Resumed,
    /// Asks where to save a copy of an attachment, then copies it there.
    SaveAttachmentAs {
        source: std::path::PathBuf,
        name: String,
    },
    /// The reader tried to open this message's attachment and its file is
    /// gone: finds it again or lets it download again.
    AttachmentMissing {
        chat: ChatId,
        message: String,
        card: Option<usize>,
        path: PathBuf,
    },
    /// Opens the log, or shows it in its folder, off the interface thread;
    /// only a failure reports back.
    OpenLog(PathBuf),
    /// Shows a downloaded attachment in its folder off the interface thread.
    ShowFileInFolder {
        chat: ChatId,
        message: String,
        path: PathBuf,
    },
    /// Asks for one folder, then saves every named attachment into it.
    SaveAttachments {
        files: Vec<(std::path::PathBuf, String)>,
    },
    /// Reads and decodes an image file off the UI thread for clipboard writing.
    PrepareClipboardImage(PathBuf),
    /// Deletes an imported pack directory.
    DeleteStickerPack {
        dir: PathBuf,
    },
    /// Internal pack-import result. An empty error means the picker was canceled.
    StickerPackImported {
        result: Result<String, String>,
    },
    /// Downloads a sticker pack shared in a chat so it can be viewed.
    ViewStickerPack {
        chat: ChatId,
        message: String,
    },
    /// Internal: a shared sticker pack finished downloading.
    StickerPackViewed {
        result: Result<(StickerPack, String), String>,
    },
    /// Copies a viewed pack into the packs here.
    AddStickerPack {
        dir: PathBuf,
        name: String,
    },
    /// Sends a pack as a WhatsApp sticker pack message.
    SendStickerPack {
        chat: ChatId,
        dir: PathBuf,
    },
    /// Chooses a picture to make a sticker from.
    PickStickerPicture,
    /// Internal: the chosen picture, its size, and whether it has see-through
    /// pixels; or an empty error when the choice was cancelled.
    StickerPicturePicked {
        result: Result<(PathBuf, u32, u32, bool), String>,
    },
    /// Makes a sticker from a picture, then adds it to favorites or, with a
    /// chat, sends it there.
    MakeSticker {
        source: PathBuf,
        crop: crate::model::StickerCrop,
        transparent: bool,
        emojis: Vec<String>,
        chat: Option<ChatId>,
        quoting: Option<crate::model::ReplyTarget>,
    },
    /// Internal: a made sticker, and where it goes.
    StickerMade {
        result: Result<PathBuf, String>,
        chat: Option<ChatId>,
        quoting: Option<crate::model::ReplyTarget>,
    },
    /// Builds a bounded pasted-picture preview away from the UI thread.
    PreparePicturePreview {
        target: crate::app::AttachmentId,
        width: usize,
        height: usize,
        rgba: Arc<Vec<u8>>,
    },
    /// Internal: the bounded preview produced by a blocking worker.
    PicturePreviewReady {
        target: crate::app::AttachmentId,
        image: Option<egui::ColorImage>,
    },
    /// Reads a staged picture's size, so the cropper can open on it.
    InspectPicture {
        target: crate::app::AttachmentId,
        path: PathBuf,
    },
    /// Internal: the inspected picture, or why it could not be read.
    PictureInspected {
        target: crate::app::AttachmentId,
        result: Result<crate::model::InspectedPicture, String>,
    },
    /// Reads the colours a pixelated region of the picture being edited is
    /// painted in, so the editor shows what writing it will.
    SamplePicture {
        target: crate::app::AttachmentId,
        origin: crate::model::PictureOrigin,
    },
    /// Internal: the sampled colours, or why they could not be read.
    PictureSampled {
        target: crate::app::AttachmentId,
        result: Result<crate::model::PictureBlocks, String>,
    },
    /// Draws the marks on a staged picture, then turns and crops it, writing
    /// the result beside the media cache so it can be sent in place of the
    /// original.
    ApplyPictureEdit {
        target: crate::app::AttachmentId,
        origin: crate::model::PictureOrigin,
    },
    /// Internal: the edited picture, ready to replace the staged attachment.
    PictureEdited {
        target: crate::app::AttachmentId,
        result: Result<PathBuf, String>,
    },
    /// Creates an empty local sticker pack under the given name.
    CreateStickerPack {
        name: String,
    },
    /// Files a sticker into a local pack by its content, or takes it out.
    /// The sticker's own file stays where it is.
    SetStickerPack {
        pack: PathBuf,
        sticker: PathBuf,
        member: bool,
    },
    /// Saves a name through contact sync. `first_name` is the short display
    /// name; `to_phone` also adds it to the phone's address book.
    SaveContact {
        id: String,
        full_name: String,
        first_name: Option<String>,
        to_phone: bool,
    },
    /// Deletes a contact here and on the phone.
    RemoveContact(String),
    /// Internal contact-deletion result.
    ContactDeleted {
        generation: u64,
        id: String,
        error: Option<String>,
    },
    /// Internal contact-save result.
    ContactSaved {
        generation: u64,
        id: String,
        name: String,
        first_name: Option<String>,
        error: Option<String>,
    },
    /// Checks a number, optionally saves it, and opens its chat.
    NewContact {
        request: u64,
        phone: String,
        full_name: Option<String>,
        first_name: Option<String>,
        to_phone: bool,
    },
    /// Internal number-lookup result.
    ContactChecked {
        generation: u64,
        request: u64,
        phone: String,
        full_name: Option<String>,
        first_name: Option<String>,
        to_phone: bool,
        /// The number WhatsApp has the account under, which can differ from `phone`; `None`
        /// when the number is not on WhatsApp.
        registered: Result<Option<String>, String>,
    },
    /// Downloads and sends a GIF as a short looping video.
    SendGif {
        chat: ChatId,
        gif: Gif,
        quoting: Option<crate::model::ReplyTarget>,
    },
    /// Searches GIPHY or lists trending results for an empty query.
    SearchGifs {
        query: String,
        key: String,
        offset: usize,
        request: u64,
    },
    /// Downloads one GIF result's animated preview when its tile shows.
    FetchGifAnimation {
        id: String,
        url: String,
        extension: String,
    },
    /// Loads recent and saved stickers for the picker.
    RecentStickers,
    React {
        chat: ChatId,
        message: String,
        emoji: String,
    },
    SetArchived(ChatId, bool),
    Archived {
        chat: ChatId,
        archived: bool,
        at: i64,
        request: u64,
        result: Result<(), ()>,
    },
    /// Leaves a group or channel. `archive` also hides the chat in Archived.
    LeaveGroup {
        chat: ChatId,
        archive: bool,
    },
    /// Deletes a chat on the phone, then here once the phone agreed.
    DeleteChat(ChatId),
    /// Whether the phone deleted a chat requested through `DeleteChat`.
    ChatDeleted {
        chat: ChatId,
        deleted: bool,
        through: i64,
    },
    /// Clears a chat's messages on the phone, then here once the phone
    /// agreed. The chat itself stays.
    ClearChat(ChatId),
    /// Whether the phone cleared a chat requested through `ClearChat`.
    ChatCleared {
        chat: ChatId,
        cleared: bool,
        through: i64,
    },
    SetPinned(ChatId, bool),
    /// Pins or unpins one message for everyone in the chat.
    /// `Some(duration)` pins for that length; `None` unpins.
    SetMessagePinned {
        chat: ChatId,
        message: String,
        duration: Option<crate::model::PinDuration>,
    },
    /// Result of a pin or unpin request.
    MessagePinned {
        chat: ChatId,
        message: String,
        duration: Option<crate::model::PinDuration>,
        /// When the click was made. An older answer cannot overwrite a newer one.
        at: i64,
        /// Which attempt this answer belongs to.
        generation: u64,
        /// The link the request was sent on: an answer that outlives a
        /// logout must not write the next account's archive.
        session: u64,
        expires_at: i64,
        result: Result<(), String>,
    },
    /// Marks a chat as a favorite, or removes the mark, here and on the phone.
    SetFavorite(ChatId, bool),
    /// The phone answered a favorites list sent at `at` holding the queued
    /// changes up to `through`.
    FavoritesSent {
        through: i64,
        at: i64,
        success: bool,
    },
    PairWithPhone(String),
    /// Unlinks the device remotely and locally.
    Unlink,
    /// Unlinks this account and deletes its local folders.
    RemoveAccount,
    Reconnect,
    /// Starts a fresh WhatsApp client over the same device store, for a link
    /// the library ended for good (a spent QR-only pairing) and that a
    /// reconnect therefore cannot revive.
    Relink,
    /// Use this proxy setting and reconnect. Empty follows the environment.
    SetProxy(String),
    /// The language of the worker's own words to the person: file dialog
    /// titles and failure texts. A worker starts in it; this follows a change.
    SetLocale(crate::i18n::Locale),
    /// Sets aside an unreadable archive and the linked session, then starts
    /// over with a new archive and a new link.
    StartOverArchive,
    /// Whether the person is looking at ZapFast. While they are not, the
    /// linked phone keeps receiving push notifications.
    SetOnline(bool),
    Shutdown,
    /// Internal send result.
    Sent {
        chat: ChatId,
        id: String,
        error: Option<String>,
    },
    /// Internal attachment-download result.
    Downloaded {
        card: Option<usize>,
        chat: ChatId,
        id: String,
        result: Result<PathBuf, String>,
    },
    /// Internal motion-clip or audio-sticker sound download result.
    MotionDownloaded {
        chat: ChatId,
        id: String,
        /// The account the download belongs to.
        session: u64,
        result: Result<PathBuf, String>,
    },
    /// Internal recent-sticker download result.
    StickerFetched {
        hash: String,
        result: Result<PathBuf, String>,
    },
    /// Internal profile-picture result: the picture's bytes, or none.
    AvatarFetched {
        /// Which lookup answers, as a newer one may have replaced it.
        lookup: u64,
        id: String,
        full: bool,
        force: bool,
        attempt: u32,
        picture: Option<Vec<u8>>,
    },
    /// Internal retryable profile-picture failure.
    AvatarFailed {
        /// Which lookup failed, as a newer one may have replaced it.
        lookup: u64,
        id: String,
        full: bool,
        force: bool,
        /// The failed attempt's number, which the retry counts.
        attempt: u32,
        /// WhatsApp refused it for asking too fast.
        limited: bool,
    },
    /// Internal account about-text result, for the account session that asked.
    MeInfo {
        session: u64,
        about: Option<String>,
    },
    /// Internal GIPHY result.
    GifResults {
        query: String,
        offset: usize,
        request: u64,
        results: Result<GifPage, GifError>,
    },
    /// Internal GIF animated-preview result.
    GifAnimated {
        id: String,
        path: Option<PathBuf>,
    },
    /// Measures this account's media cache for Settings, answered by
    /// `Event::StorageStats` with the same `token`.
    LoadStorageStats {
        token: u64,
    },
    /// Deletes the files in this account's media cache, never the archive,
    /// so attachments download again when viewed. Answered like
    /// `LoadStorageStats`, with `cleared` set.
    ClearMediaCache {
        token: u64,
    },
    /// Internal: a measurement made off the runtime, after a clear when
    /// `cleared`.
    StorageMeasured {
        stats: Option<StorageStats>,
        token: u64,
        cleared: bool,
        /// Some files of a cache being cleared could not be deleted.
        failed: bool,
    },
    /// Internal file-picker result.
    Picked {
        chat: ChatId,
        paths: Vec<PathBuf>,
        documents: bool,
    },
    /// Internal uploaded attachment ready for archiving and sending.
    Outbound {
        chat: ChatId,
        row: Box<Message>,
        raw: Vec<u8>,
        /// Its place in the chat's line, for an attachment that waits for the
        /// one staged before it.
        turn: Option<SendTurn>,
    },
    /// Internal: a sticker prepared off the worker, to show in its chat and
    /// then upload in its turn.
    StickerFiled {
        pick: Box<StickerPick>,
        sticker: Result<PreparedSticker, String>,
    },
    /// Internal: a sticker already in its chat could not be uploaded.
    StickerUploadFailed {
        chat: ChatId,
        id: String,
        turn: SendTurn,
        error: String,
    },
    /// Phone numbers a group's metadata named, as (privacy id, number).
    LearnNumbers(Vec<(String, String)>),
    /// Internal send audience. The sender waits for it to be archived.
    GroupRecipients {
        chat: ChatId,
        id: String,
        recipients: Vec<String>,
        lids: Vec<(String, String)>,
        stored: tokio::sync::mpsc::UnboundedSender<bool>,
    },
    /// Internal protocol fallback, scoped to the connection that requested it.
    ResolveMessageSecret {
        session: u64,
        chat: ChatId,
        sender: String,
        message: String,
        reply: tokio::sync::oneshot::Sender<
            Option<whatsapp_rust::wacore::msg_secret::ResolvedMessageSecret>,
        >,
    },
    /// Whether WhatsApp took the reaction being sent to a message.
    ReactionSent {
        session: u64,
        chat: ChatId,
        message: String,
        succeeded: bool,
    },
    /// Internal group metadata result.
    GroupInfo {
        chat: ChatId,
        /// Metadata request operation that produced this reply.
        request_generation: u64,
        name: Option<String>,
        description: String,
        /// Description notice generation when this metadata was requested.
        description_generation: u64,
        participants: Vec<String>,
        read_only: bool,
        ephemeral_expiration: Option<u32>,
        ephemeral_setting_timestamp: Option<i64>,
        /// The chat's leave generation when this metadata was asked for. A
        /// snapshot older than a confirmed leave cannot undo it.
        leave_generation: u64,
        /// Whether only admins may edit the group's name and photo.
        info_locked: bool,
        /// Whether we are an admin of the group.
        admin: bool,
        /// The chat's rename generation when this metadata was asked for. A
        /// snapshot older than a rename made here cannot restore the old name.
        subject_generation: u64,
        /// The group's permissions and admins.
        settings: crate::model::GroupSettings,
        /// The chat's management generation when this metadata was asked
        /// for. A snapshot older than a permission or member change made here
        /// cannot undo it.
        settings_generation: u64,
    },
    /// Refreshes WhatsApp Communities and their linked subgroups from WhatsApp.
    RefreshCommunities,
    /// Internal community hierarchy metadata learned from `fetch_metadata`.
    GroupCommunityMeta {
        chat: ChatId,
        request_generation: u64,
        parent_group_jid: Option<ChatId>,
        is_parent_group: bool,
        is_default_sub_group: bool,
    },
    /// Internal result of refreshing participating communities and their subgroups.
    CommunitiesLoaded {
        session: u64,
        generation: u64,
        /// Each participating community paired with whether its subgroup list
        /// was fetched successfully (`false` preserves cached subgroups).
        communities: Vec<(crate::model::CommunityInfo, bool)>,
    },
    /// Internal failure when participating communities could not be refreshed.
    CommunitiesRefreshFailed {
        session: u64,
        generation: u64,
        error: String,
    },
    /// Joins a subgroup inside a community.
    JoinCommunitySubgroup {
        community: ChatId,
        subgroup: ChatId,
    },
    /// Internal result of joining a community subgroup.
    JoinSubgroupResult {
        session: u64,
        community: ChatId,
        subgroup: ChatId,
        /// Whether an admin still has to let us in.
        result: Result<bool, String>,
    },
    /// Internal pairing-code result.
    PairCode {
        result: Result<String, String>,
    },
    /// Internal account read-receipt setting.
    ReceiptsPrivacy {
        disabled: bool,
    },
    /// Full account privacy snapshot, or a failed fetch.
    AccountPrivacy {
        values: Vec<(crate::privacy::PrivacyKind, crate::privacy::PrivacyChoice)>,
        failed: bool,
    },
    /// Asks the phone for the account privacy snapshot again.
    FetchAccountPrivacy,
    /// Writes one account privacy category on the phone.
    SetAccountPrivacy {
        kind: crate::privacy::PrivacyKind,
        choice: crate::privacy::PrivacyChoice,
    },
    /// A confirmed SET for one category.
    AccountPrivacySaved {
        kind: crate::privacy::PrivacyKind,
    },
    /// A failed SET; the interface restores the last snapshot.
    AccountPrivacyFailed {
        kind: crate::privacy::PrivacyKind,
    },
    /// Internal: followed channels and whether each is muted on the server.
    ChannelMutes(Vec<(String, bool)>),
    /// Internal: every followed channel and the name the server gives it
    /// (blank when it has none), from the query numbered `generation`.
    ChannelNames {
        generation: u64,
        names: Vec<(String, String)>,
    },
    /// Internal: the pictures of followed channels, or `None` when the list
    /// could not be read.
    ChannelPictures(Option<Vec<(ChatId, ChannelPicture)>>),
    /// Looks up the group behind an invite code without joining.
    PreviewInvite(crate::model::InviteTarget),
    /// Joins the group behind an invite code.
    JoinInvite(crate::model::InviteTarget),
    /// Internal result of joining through an invite.
    InviteJoined {
        /// The account session that asked, so an answer that comes after a
        /// logout files no group in the account linked next.
        session: u64,
        target: crate::model::InviteTarget,
        result: Result<(ChatId, bool), String>,
    },
    /// Ask GitHub whether a newer release exists.
    CheckForUpdates,
    InspectUpdate,
    DownloadUpdate {
        release: crate::updates::Release,
        source: crate::updates::Source,
    },
    InstallUpdate {
        prepared: Box<crate::updates::Prepared>,
        arguments: Vec<String>,
    },
}

#[derive(Debug)]
pub enum Event {
    Blocklist {
        state: crate::blocking::Blocklist,
        error: Option<crate::blocking::Failure>,
    },
    /// Apply a privacy-id mapping together with its chat locks and blocklist.
    BlocklistMapped {
        from: ChatId,
        to: ChatId,
        chats: Vec<Chat>,
        state: crate::blocking::Blocklist,
    },
    /// The phone's "Disable link previews", sent at start and on every change.
    LinkPreviewsDisabled(bool),
    /// What the page at `url` says about itself, or `None` when it said nothing.
    LinkPreview {
        url: String,
        preview: Option<crate::model::ComposedPreview>,
    },
    InteractiveReplyState {
        chat: ChatId,
        message: String,
        pending: bool,
    },
    PollCreated {
        chat: ChatId,
        error: Option<String>,
    },
    /// How many chats these messages may be forwarded to at once: one when
    /// any of them was forwarded many times, as on WhatsApp.
    ForwardLimit {
        from_chat: ChatId,
        messages: Vec<String>,
        limit: usize,
    },
    PollVoted {
        chat: ChatId,
        message: String,
        error: Option<String>,
    },
    Link(LinkStatus),
    /// Linked account identity.
    Me {
        id: String,
        /// Our privacy id (`@lid`), when known.
        lid: Option<String>,
        name: Option<String>,
        about: Option<String>,
    },
    /// Full chat list, newest first.
    Chats(Vec<Chat>),
    /// Every label in creation order. Chats carry the labels they wear.
    Labels(Vec<crate::model::Label>),
    /// Participating WhatsApp Communities and their linked subgroups.
    Communities(Vec<crate::model::CommunityInfo>),
    /// Failed attempt to refresh participating WhatsApp Communities.
    CommunitiesRefreshFailed(String),
    /// Outcome of joining a community subgroup.
    SubgroupJoined {
        community: ChatId,
        subgroup: ChatId,
        error: Option<String>,
        /// The group lets people in by an admin's approval, now asked for.
        pending: bool,
    },
    /// Unsent text stored for each chat, sent once at startup.
    Drafts(Vec<(ChatId, String)>),
    /// The starred messages of one chat, for the mark in the conversation.
    Stars {
        chat: ChatId,
        ids: Vec<String>,
    },
    /// A star that changed in the archive: one the server accepted for a
    /// click here (`local`), or one made on the phone or another device.
    StarChanged {
        chat: ChatId,
        message: String,
        starred: bool,
        local: bool,
    },
    /// The starred messages, newest star first.
    StarredList(Vec<crate::archive::Starred>),
    /// Messages in one chat matching a search, newest first, echoing the
    /// query, range and request so a stale answer can be told apart.
    ChatHits {
        chat: ChatId,
        query: String,
        from: Option<i64>,
        until: Option<i64>,
        request: u64,
        messages: Vec<Message>,
        /// Whether the archive held more matches than `messages` carries, so
        /// the pane can say so instead of dropping them silently.
        truncated: bool,
    },
    /// The archive could not answer the in-chat search of this `request`. The
    /// reason comes as an `Error`.
    ChatSearchFailed(u64),
    /// One chat's media, documents and links, newest first, for the info
    /// panel, or why they could not be listed.
    ChatShared {
        request: u64,
        result: Result<crate::model::ChatMedia, String>,
    },
    /// What the info panel lists for a chat changed in the archive: a
    /// picture, a video, a document or a linked text was filed, imported,
    /// edited, revoked or deleted, or the chat was cleared.
    ChatSharedChanged(ChatId),
    /// A page of a chat's photos and playable videos, oldest first, answering
    /// `Command::LoadChatMedia` with the `around` it was asked with.
    ChatMedia {
        chat: ChatId,
        around: Option<String>,
        items: Vec<crate::model::MediaItem>,
    },
    ChatUpdated(Box<Chat>),
    /// Active pins of one chat, for the line under its header.
    Pins {
        chat: ChatId,
        items: Vec<crate::archive::Pinned>,
    },
    /// A pin the server accepted, or refused, for one message.
    PinChanged {
        chat: ChatId,
        message: String,
        duration: Option<crate::model::PinDuration>,
    },
    /// Chat messages in ascending order. `older` prepends them; `complete`
    /// means the archive has no earlier rows.
    Messages {
        chat: ChatId,
        messages: Vec<Message>,
        older: bool,
        complete: bool,
    },
    /// History toward a message (`Command::LoadUntil`) that could not be
    /// read, and why. It ends the chat's wait for older history as an empty
    /// older page does, and is one event so that the replied-message jump
    /// waiting on it says this error alone, never "not found" before it.
    HistoryUnavailable {
        chat: ChatId,
        error: String,
    },
    MessageUpdated(Box<Message>),
    ChatExportProgress {
        request: u64,
        counts: crate::archive::chat_export::Counts,
    },
    ChatExportFinished {
        request: u64,
        result: Result<Option<(PathBuf, crate::archive::chat_export::Counts)>, String>,
    },
    /// The account's media cache as measured, `None` when it could not be
    /// read. `cleared` says the cache was just emptied, so files the
    /// interface still points into it are gone; `failed` that some of them
    /// could not be deleted.
    StorageStats {
        stats: Option<StorageStats>,
        token: u64,
        cleared: bool,
        failed: bool,
    },
    /// Files selected for the composer, to go as documents when `documents`.
    Picked {
        chat: ChatId,
        paths: Vec<PathBuf>,
        documents: bool,
    },
    /// Live incoming message, for desktop notification when `notify` and
    /// for ending its sender's typing state either way.
    Incoming {
        chat: ChatId,
        message: Box<Message>,
        /// Whether it should raise a notification: unread, and not replayed
        /// during history sync.
        notify: bool,
    },
    /// Live read or played receipts from another of our devices, so a desktop
    /// notification still waiting for read sync can be cancelled without waiting
    /// for the whole chat to become read.
    ReadElsewhere {
        chat: ChatId,
        ids: Vec<String>,
        /// Timestamp of the newest known message named in `ids`, when archived.
        read_through: Option<i64>,
    },
    Contacts(Vec<Contact>),
    /// Message search results with their query, newest first.
    SearchHits {
        query: String,
        messages: Vec<Message>,
    },
    Typing {
        chat: ChatId,
        sender: String,
        activity: Option<ChatActivity>,
    },
    Presence {
        id: String,
        online: bool,
        last_seen: Option<i64>,
    },
    Avatar {
        id: String,
        full: bool,
        path: Option<PathBuf>,
        /// Whether the file on disk changed; a revalidation that keeps the
        /// same bytes leaves the cached texture alone.
        changed: bool,
    },
    MessageDeleted {
        chat: ChatId,
        id: String,
    },
    /// A chat was deleted here or on a linked device.
    ChatRemoved {
        chat: ChatId,
    },
    /// A chat's messages were cleared while the chat itself stays.
    ChatCleared {
        chat: ChatId,
        through: i64,
        delete_starred: bool,
        kept_starred: bool,
    },
    /// GIF search results or failure.
    Gifs {
        query: String,
        offset: usize,
        request: u64,
        results: Result<GifPage, GifError>,
    },
    /// A GIF result's animated preview finished downloading.
    GifAnimated {
        id: String,
        path: Option<PathBuf>,
    },
    /// A picture chosen for the sticker maker: its file, size, and whether it
    /// has see-through pixels.
    StickerPicture {
        path: PathBuf,
        width: u32,
        height: u32,
        transparent: bool,
    },
    /// Bounded preview pixels; only the UI uploads the texture.
    PicturePreviewReady {
        target: crate::app::AttachmentId,
        image: Option<egui::ColorImage>,
    },
    /// A staged picture's size, so the cropper can open on it.
    PictureInspected {
        target: crate::app::AttachmentId,
        result: Result<crate::model::InspectedPicture, String>,
    },
    /// The colours a pixelated region of the picture being edited is
    /// painted in, or why they could not be read.
    PictureSampled {
        target: crate::app::AttachmentId,
        result: Result<crate::model::PictureBlocks, String>,
    },
    /// An edited picture, ready to replace the staged attachment, or why it
    /// could not be written.
    PictureEdited {
        target: crate::app::AttachmentId,
        result: Result<PathBuf, String>,
    },
    /// A shared sticker pack, ready to view, with its publisher; or why it
    /// could not be opened.
    StickerPackPreview(Result<(StickerPack, String), String>),
    /// Favorite stickers, packs, recent stickers, and stickers others sent,
    /// for the picker, with the emojis each sticker is tagged with.
    Stickers {
        favorites: Vec<PathBuf>,
        packs: Vec<StickerPack>,
        recent: Vec<PathBuf>,
        received: Vec<PathBuf>,
        emojis: std::collections::HashMap<PathBuf, Vec<String>>,
    },
    Media {
        card: Option<usize>,
        chat: ChatId,
        message: String,
        result: Result<PathBuf, String>,
    },
    /// How far an attachment download has got, for its ring.
    DownloadProgress {
        chat: ChatId,
        message: String,
        percent: u8,
    },
    /// How far a file being sent has gone out, for the strip above the
    /// composer, and roughly how many seconds the rest takes. The first one,
    /// at 0, comes before it is prepared.
    UploadProgress {
        id: u64,
        gate: crate::model::UploadGate,
        chat: ChatId,
        name: String,
        percent: u8,
        seconds_left: Option<u32>,
    },
    /// The upload with this id is over, sent or not.
    UploadEnded {
        id: u64,
    },
    /// A motion photo's clip finished downloading, or failed.
    Motion {
        chat: ChatId,
        message: String,
        result: Result<PathBuf, String>,
    },
    /// Link-time history sync state.
    Syncing(bool),
    /// Reported history-sync percentage.
    SyncProgress(u32),
    /// Phone-history result. `more` indicates whether another request may help.
    /// `silent` marks a background page the reader did not ask for, which must
    /// not count against the phone's answers.
    OlderFetched {
        chat: ChatId,
        more: bool,
        silent: bool,
    },
    /// Whether account privacy disables direct-chat read receipts.
    ReceiptsPrivacy {
        disabled: bool,
    },
    /// Account privacy snapshot from the phone, or a failed fetch.
    AccountPrivacy {
        values: Vec<(crate::privacy::PrivacyKind, crate::privacy::PrivacyChoice)>,
        failed: bool,
    },
    /// A confirmed SET for one category.
    AccountPrivacySaved {
        kind: crate::privacy::PrivacyKind,
    },
    /// A failed SET.
    AccountPrivacyFailed {
        kind: crate::privacy::PrivacyKind,
    },
    /// How many chats this account may pin: more with WhatsApp Plus.
    PinLimit(usize),
    /// The followed message's receipts, sent when following starts and
    /// whenever one arrives.
    Receipts(crate::model::MessageReceipts),
    /// ZapFast's copy of an audio file chosen for one chat's notifications,
    /// or why it could not be used.
    ChatSoundPicked {
        chat: ChatId,
        result: Result<std::path::PathBuf, String>,
    },
    /// A folder chosen for new downloads.
    DownloadFolderPicked(std::path::PathBuf),
    /// The copy of a chosen wallpaper image, or why it could not be used.
    WallpaperImagePicked(Result<std::path::PathBuf, String>),
    /// ZapFast's copy of an audio file chosen as a notification sound, or why
    /// it could not be used.
    NotificationSoundPicked {
        mention: bool,
        result: Result<std::path::PathBuf, String>,
    },
    /// A copy of a message or mention sound that named a file of the
    /// person's own, stored only while the sound still names `from`.
    SoundAdopted {
        mention: bool,
        from: std::path::PathBuf,
        to: std::path::PathBuf,
    },
    /// The group behind an invite link.
    InvitePreview {
        target: crate::model::InviteTarget,
        result: Result<crate::model::InviteInfo, String>,
    },
    /// Joining through an invite finished; `pending` means admins must
    /// approve first.
    InviteJoined {
        target: crate::model::InviteTarget,
        result: Result<(ChatId, bool), String>,
    },
    /// A picture picked for a group being created, staged as a JPEG.
    NewGroupPicture(Result<std::path::PathBuf, String>),
    /// A group's invite link, or why it could not be had.
    GroupInviteLink {
        chat: ChatId,
        reset: bool,
        result: Result<crate::group_admin::InviteLink, crate::group_admin::Failure>,
    },
    /// `Command::AddGroupMembers` finished.
    GroupMembersAdded {
        chat: ChatId,
        result: Result<crate::group_admin::Added, crate::group_admin::Failure>,
    },
    /// `Command::SetGroupPermission` finished; on success the chat is
    /// already updated.
    GroupPermissionSaved {
        chat: ChatId,
        permission: crate::group_admin::Permission,
        result: Result<(), crate::group_admin::Failure>,
    },
    /// `Command::ChangeGroupMember` finished.
    GroupMemberChanged {
        chat: ChatId,
        member: ChatId,
        change: crate::group_admin::MemberChange,
        result: Result<(), crate::group_admin::Failure>,
    },
    /// `Command::CreateGroup` finished: the group is filed and can open.
    GroupCreated {
        request: u64,
        result: Result<crate::new_group::Created, crate::new_group::CreateFailure>,
    },
    /// Number lookup failed without opening a chat.
    ContactFailed {
        request: u64,
        error: String,
    },
    /// Number lookup succeeded and its chat can open.
    ContactReady {
        request: u64,
        id: String,
        name: Option<String>,
    },
    /// The current call changed state. The UI renders this and nothing else.
    Call(Box<crate::calls::CallUpdate>),
    /// A group call ZapFast cannot join while [`crate::calls::GROUP_CALLS_ENABLED`] is off:
    /// ringing (`phase` is `Incoming`), so the window says who is calling and to answer on the
    /// phone, or over, so that word is taken back. It never takes the call screen.
    PhoneOnlyCall(Box<crate::calls::CallUpdate>),
    /// The devices the call screen can offer.
    CallDevices(Box<crate::calls::DeviceList>),
    /// The account's call entries, newest first, for the Calls page.
    CallLog {
        entries: Vec<Message>,
        session: u64,
    },
    CallLogClearFailed,
    /// The account's status updates, newest first, for the Updates page.
    Statuses(Vec<StatusUpdate>),
    /// Our status post `attempt` went out: its draft can go.
    StatusPosted {
        attempt: u64,
    },
    /// Posting a status failed; the draft stays to retry.
    StatusFailed {
        attempt: u64,
        error: String,
    },
    /// A status the person liked or unliked, so the heart shows the truth,
    /// and the emoji it went out with, empty for WhatsApp's own.
    StatusLiked {
        id: String,
        liking: bool,
        emoji: String,
    },
    /// The statuses this device has liked, each with its emoji, read when the
    /// feed loads, so the hearts are filled again after a restart.
    StatusLikes {
        likes: Vec<(String, String)>,
    },
    /// The picture picked for a status post, under the pick that asked, or
    /// none when the picker closed.
    StatusImagePicked {
        token: u64,
        path: Option<PathBuf>,
    },
    /// The clip picked for a status post, and the token it was asked with.
    /// The picture a phone shows before it downloads the clip rides along, with
    /// the clip's length, so the draft can show what will be posted.
    StatusVideoPicked {
        token: u64,
        path: Option<PathBuf>,
        thumbnail: Option<Vec<u8>>,
        seconds: Option<u32>,
    },
    /// One video frame for the call screen: our own preview, the peer's picture, or both.
    CallVideo {
        local: Option<Arc<egui::ColorImage>>,
        remote: Option<Arc<egui::ColorImage>>,
        /// Whose picture `remote` is on a group call, by chat id; `None` for the peer of a
        /// one-to-one call.
        from: Option<String>,
    },
    /// Informational toast message.
    Info(String),
    /// A decoded image ready to be written to the clipboard on the interface thread.
    ClipboardImage(Result<crate::model::DecodedImage, String>),
    /// A check for a newer release than this build ended: the release if
    /// there is one, or why GitHub could not be asked.
    UpdateChecked(Result<Option<crate::updates::Release>, String>),
    UpdateSupport(Result<crate::updates::Installation, String>),
    UpdateProgress {
        received: u64,
        total: u64,
    },
    UpdateDownloaded(Result<Box<crate::updates::Prepared>, String>),
    UpdateInstalling(Result<(), String>),
    /// A send was refused before anything left this computer. It returns
    /// what was being sent so the user loses neither text nor a recording.
    SendRefused {
        chat: ChatId,
        quoting: Option<crate::model::ReplyTarget>,
        unsent: Unsent,
        reason: Refusal,
    },
    /// Unlinking was refused: the archive cannot be read, so it could not be
    /// cleared either.
    UnlinkRefused,
    /// Sent before `LinkStatus::LoggedOut`: whether the chats of the number
    /// that was unlinked are still in the archive, which could not be cleared.
    ChatsKept(bool),
    /// An edit was not sent. It returns the new text in wire form, so the
    /// reader does not type it again; [`Event::Error`] says why.
    EditRefused {
        chat: ChatId,
        id: String,
        text: String,
    },
    /// The account folders were deleted after RemoveAccount.
    AccountRemoved,
    ArchiveFailed {
        archived: bool,
        failure: ArchiveFailure,
    },
    Error(String),
    /// WhatsApp refused or replaced this account's connection. Shown like an
    /// error, and taken back once the account is connected again.
    ConnectionError(String),
    /// The phone left the reader's request for older messages unanswered.
    /// Shown like an error, and taken back by `PhoneAnswered`.
    PhoneSilent(String),
    /// The phone answered, or is no longer linked, after a `PhoneSilent`.
    PhoneAnswered,
    /// A change to a group's name or photo went to WhatsApp (`saving`), or
    /// WhatsApp answered it.
    GroupSaving {
        chat: ChatId,
        saving: bool,
    },
    /// A disappearing-timer change went to WhatsApp (`saving`), or WhatsApp
    /// answered it, for a direct chat or a group. The chat keeps its current
    /// timer until the answer.
    TimerSaving {
        chat: ChatId,
        saving: bool,
    },
}

/// A change to a group's info, as sent to WhatsApp.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GroupEdit {
    /// The new subject.
    Name(String),
    /// The new description, empty when removed.
    Description(String),
    /// A new photo, or none.
    Picture { removed: bool },
    /// The new disappearing-message duration in seconds; zero turns it off.
    Timer(u32),
}

/// WhatsApp's answer to a group management command, read on the runtime and
/// filed by the worker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GroupAnswer {
    Link {
        reset: bool,
        result: Result<crate::group_admin::InviteLink, crate::group_admin::Failure>,
    },
    Added(Result<Vec<MemberAnswer>, crate::group_admin::Failure>),
    Permission {
        permission: crate::group_admin::Permission,
        members: bool,
        result: Result<(), crate::group_admin::Failure>,
    },
    Member {
        member: ChatId,
        change: crate::group_admin::MemberChange,
        result: Result<Vec<MemberAnswer>, crate::group_admin::Failure>,
    },
}

/// What WhatsApp said about one person in a member change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberAnswer {
    /// The person's canonical chat id.
    pub id: ChatId,
    /// WhatsApp's error code for them, such as "403"; `None` when accepted.
    pub error: Option<String>,
}

/// A group WhatsApp created for `Command::CreateGroup`, read on the runtime
/// and filed by the worker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreatedGroup {
    /// The group's canonical chat id.
    pub chat: ChatId,
    pub subject: String,
    /// The members under canonical chat ids, ourselves included.
    pub participants: Vec<String>,
    /// Whether we are an admin, as the creator is.
    pub admin: bool,
    pub info_locked: bool,
    pub read_only: bool,
    /// Its permissions and admins.
    pub settings: crate::model::GroupSettings,
    /// When WhatsApp made it, in Unix seconds.
    pub created_at: i64,
    /// The people picked whom WhatsApp did not add. Empty when the members
    /// could not be confirmed.
    pub unadded: Vec<ChatId>,
}

/// Where a channel's picture lives on WhatsApp's media servers, as the
/// channel's metadata names it. Channels have no profile picture a contact
/// lookup would find.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChannelPicture {
    /// The full-size picture's direct path.
    pub full: Option<String>,
    /// The small preview's direct path.
    pub preview: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveFailure {
    Offline,
    Read,
    Sync,
    Write,
}

/// Why the worker refused a send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Blocked,
    /// There is no WhatsApp connection.
    Offline,
    /// The message being replied to cannot be quoted, because its row or its
    /// original protobuf is missing, unreadable, or deleted (a view-once
    /// message is quoted from its row, without one). Sending anyway
    /// would deliver the reply without its quote.
    QuoteUnavailable,
    /// View-once sends must be one photo or video, not a document or batch.
    UnsupportedViewOnce,
}

/// The content of a refused send.
#[derive(Clone, Debug, PartialEq)]
pub enum Unsent {
    /// Composer text in wire form, with `@user` mention tokens.
    Text(String),
    /// The spot a location was to send, so the dialog can come back with it.
    Location {
        latitude: f64,
        longitude: f64,
    },
    Voice(Vec<f32>),
    Files {
        paths: Vec<PathBuf>,
        documents: bool,
        view_once: bool,
        caption: Option<String>,
    },
    Image {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        view_once: bool,
        caption: Option<String>,
    },
    Sticker,
    Gif,
}

/// Cross-thread window wake handle: repaints whichever window exists.
pub use fastframe_shell::Waker;

/// UI handle to the backend runtime.
pub struct Backend {
    startup: Option<tokio::sync::oneshot::Sender<()>>,
    commands: mpsc::UnboundedSender<Command>,
    events: std::sync::mpsc::Receiver<Event>,
    thread: Option<std::thread::JoinHandle<()>>,
    offline: bool,
    #[cfg(any(test, feature = "demo"))]
    demo_commands: Option<std::sync::Mutex<Vec<Command>>>,
    #[cfg(any(test, feature = "demo"))]
    demo_events: Option<std::sync::mpsc::Sender<Event>>,
    #[cfg(any(test, feature = "demo"))]
    demo_waker: Waker,
}

impl Backend {
    /// `locale` is the interface's language from the first moment: the worker
    /// opens the archive and links before it reads its first command, and it
    /// may have to say why that failed.
    pub fn spawn(dirs: AccountDirs, locale: crate::i18n::Locale, waker: Waker) -> Self {
        let (command_tx, command_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = std::sync::mpsc::channel();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("zapfast-runtime")
            .enable_all()
            .build()
            .expect("unable to start the async runtime");
        let worker_commands = command_tx.clone();
        let (startup, started) = tokio::sync::oneshot::channel();
        let thread = std::thread::Builder::new()
            .name("zapfast-backend".to_string())
            .spawn(move || {
                runtime.block_on(async move {
                    if started.await.is_ok() {
                        worker::run(dirs, locale, event_tx, worker_commands, command_rx, waker)
                            .await;
                    }
                });
                runtime.shutdown_timeout(Duration::from_secs(3));
            })
            .expect("unable to start the backend thread");

        Self {
            startup: Some(startup),
            commands: command_tx,
            events: event_rx,
            thread: Some(thread),
            offline: false,
            #[cfg(any(test, feature = "demo"))]
            demo_commands: None,
            #[cfg(any(test, feature = "demo"))]
            demo_events: None,
            #[cfg(any(test, feature = "demo"))]
            demo_waker: Waker::default(),
        }
    }

    /// Creates a disconnected backend and event sender for demos and tests.
    pub fn detached() -> (Self, std::sync::mpsc::Sender<Event>) {
        let (command_tx, _command_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = std::sync::mpsc::channel();
        (
            Self {
                startup: None,
                commands: command_tx,
                events: event_rx,
                thread: None,
                offline: true,
                #[cfg(any(test, feature = "demo"))]
                demo_commands: None,
                #[cfg(any(test, feature = "demo"))]
                demo_events: Some(event_tx.clone()),
                #[cfg(any(test, feature = "demo"))]
                demo_waker: Waker::default(),
            },
            event_tx,
        )
    }

    /// A detached backend whose startup permit the test can watch.
    #[cfg(test)]
    pub(crate) fn detached_with_startup() -> (Self, tokio::sync::oneshot::Receiver<()>) {
        let (mut backend, _) = Self::detached();
        let (startup, started) = tokio::sync::oneshot::channel();
        backend.startup = Some(startup);
        (backend, started)
    }

    /// Records commands without a runtime or network connection.
    #[cfg(test)]
    pub(crate) fn recording() -> (Self, mpsc::UnboundedReceiver<Command>) {
        let (backend, inbox, _) = Self::recording_with_events();
        (backend, inbox)
    }

    /// Records commands and lets a test deliver events.
    #[cfg(test)]
    pub(crate) fn recording_with_events() -> (
        Self,
        mpsc::UnboundedReceiver<Command>,
        std::sync::mpsc::Sender<Event>,
    ) {
        let (mut backend, events) = Self::detached();
        let (commands, inbox) = mpsc::unbounded_channel();
        backend.commands = commands;
        backend.offline = false;
        (backend, inbox, events)
    }

    /// Disables commands except shutdown.
    pub fn set_offline(&mut self, offline: bool) {
        self.offline = offline;
    }

    pub fn is_offline(&self) -> bool {
        self.offline
    }

    /// Queue runtime work, or handle local preview work in an offline demo.
    pub fn send(&self, command: Command) {
        if self.offline && !matches!(command, Command::Shutdown) {
            #[cfg(any(test, feature = "demo"))]
            if let Command::PreparePicturePreview {
                target,
                width,
                height,
                rgba,
            } = &command
                && let Some(events) = &self.demo_events
            {
                let (target, width, height, rgba) = (*target, *width, *height, Arc::clone(rgba));
                let events = events.clone();
                let waker = self.demo_waker.clone();
                // Offline demos use the same command/event boundary, without a WhatsApp runtime.
                std::thread::Builder::new()
                    .name("demo-picture-preview".into())
                    .spawn(move || {
                        let image = picture_edit::preview(width, height, &rgba);
                        let _ = events.send(Event::PicturePreviewReady { target, image });
                        waker.wake();
                    })
                    .ok();
                return;
            }
            #[cfg(any(test, feature = "demo"))]
            if let Command::SamplePicture { target, origin } = &command
                && let Some(events) = &self.demo_events
            {
                let (target, origin) = (*target, origin.clone());
                let events = events.clone();
                let waker = self.demo_waker.clone();
                std::thread::Builder::new()
                    .name("demo-picture-sample".into())
                    .spawn(move || {
                        let result = picture_edit::sample(&origin);
                        let _ = events.send(Event::PictureSampled { target, result });
                        waker.wake();
                    })
                    .ok();
                return;
            }
            #[cfg(any(test, feature = "demo"))]
            if let Some(commands) = &self.demo_commands {
                commands
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(command);
            }
            return;
        }
        let _ = self.commands.send(command);
    }

    /// Wake an offline demo when its local preview worker finishes.
    #[cfg(any(test, feature = "demo"))]
    pub(crate) fn attach_demo_window(&self, ctx: &egui::Context) {
        self.demo_waker.attach(ctx);
    }

    /// Captures real UI commands for an offline demo's local responder.
    #[cfg(any(test, feature = "demo"))]
    pub(crate) fn record_demo_commands(&mut self) {
        assert!(self.offline && self.thread.is_none());
        self.demo_commands = Some(Default::default());
    }

    #[cfg(any(test, feature = "demo"))]
    pub(crate) fn take_demo_commands(&self) -> Vec<Command> {
        self.demo_commands
            .as_ref()
            .map_or_else(Vec::new, |commands| {
                std::mem::take(&mut *commands.lock().unwrap_or_else(|p| p.into_inner()))
            })
    }

    /// Delivers `event` to the window as the worker would, for an offline
    /// demo playing the other side of a call.
    #[cfg(any(test, feature = "demo"))]
    pub(crate) fn deliver_demo_event(&self, event: Event) {
        if let Some(events) = &self.demo_events {
            let _ = events.send(event);
            self.demo_waker.wake();
        }
    }

    pub fn poll(&self) -> Vec<Event> {
        self.events.try_iter().collect()
    }

    /// Start database migrations only after the first window frame has been
    /// acknowledged by the update helper. Dropping this permit cancels startup.
    pub fn take_startup(&mut self) -> Option<tokio::sync::oneshot::Sender<()>> {
        self.startup.take()
    }

    /// Asks the runtime to stop, without waiting for it.
    pub fn request_shutdown(&mut self) {
        self.startup.take();
        self.send(Command::Shutdown);
    }

    /// Stops the runtime and waits for it, however long that takes, as
    /// removing an account must before deleting its files.
    pub fn shutdown(&mut self) {
        self.request_shutdown();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }

    /// Waits for a runtime asked to stop until `deadline`, and leaves it to
    /// end with the process after that. Quitting must not hang on archive
    /// work: the window is gone, and the tray's Show did nothing for as long
    /// as the first sync took (#839). The archive is SQLite, so writes cut
    /// short roll back. False when the runtime was still running.
    pub fn wait_for_shutdown(&mut self, deadline: Instant) -> bool {
        let Some(thread) = self.thread.take() else {
            return true;
        };
        while !thread.is_finished() {
            if Instant::now() >= deadline {
                log::warn!("the backend was still busy when ZapFast quit");
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = thread.join();
        true
    }
}

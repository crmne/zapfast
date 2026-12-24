//! One linked WhatsApp number inside the process.
//!
//! The window's [`crate::app::App`] owns a list of these. Views draw the
//! active account through `App`'s `Deref`. Each account has its own backend
//! thread, archive, and folders.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::app::{AttachmentDraft, ComposerMention, Conversation};
use crate::backend::{Backend, LinkStatus, Waker};
use crate::model::{
    AccountId, Chat, ChatActivity, ChatFilter, ChatId, Contact, Label, Message, PollDraft,
    StatusUpdate, StickerPack,
};
use crate::paths::{AccountDirs, AppDirs};
use crate::settings::AccountSettings;

/// How old a remembered chat picture may be before opening the chat asks
/// WhatsApp for it again. A picture changed on the phone then shows without
/// waiting out the worker's day-long cache.
pub(crate) const AVATAR_REVALIDATE: Duration = Duration::from_secs(15 * 60);

/// One WhatsApp account's runtime state.
pub struct Account {
    pub id: AccountId,
    pub dirs: AccountDirs,
    pub settings: AccountSettings,
    pub(crate) settings_dirty: bool,
    pub backend: Backend,
    pub link: LinkStatus,
    pub syncing: bool,
    pub sync_percent: Option<u32>,
    pub me: Option<String>,
    pub me_lid: Option<String>,
    pub me_name: Option<String>,
    pub me_about: Option<String>,
    /// The phone's "Disable link previews", for this account.
    pub link_previews_disabled: bool,
    /// The warning on screen that this account's phone does not answer. Every
    /// account shares one toast, taken back once none has it up.
    pub phone_silent: Option<String>,
    pub chats: Vec<Chat>,
    pub contacts: HashMap<String, Contact>,
    pub conversations: HashMap<ChatId, Conversation>,
    pub open_chat: Option<ChatId>,
    /// The background-history state last sent to this account's worker: the
    /// switch and the chat on screen.
    pub(crate) prefetch_sent: Option<(bool, Option<ChatId>)>,
    pub scroll_chat_into_view: Option<ChatId>,
    pub drafts: HashMap<ChatId, String>,
    /// Whether the open chat had a draft when opened. Keep its list priority
    /// stable while the reader types, clears, or sends that draft.
    pub(crate) open_draft_priority: bool,
    /// This account's media cache as last measured, for Settings. `None`
    /// until a measurement succeeds, so a failed one shows no numbers
    /// rather than zeroes.
    pub storage_stats: Option<crate::model::StorageStats>,
    /// The measurement being waited for; an older answer is dropped.
    pub storage_token: u64,
    /// Whether the media cache is being emptied.
    pub storage_clearing: bool,
    pub chat_export: Option<(u64, crate::archive::chat_export::Counts)>,
    pub(crate) chat_export_sequence: u64,
    pub(crate) chat_export_allowed_sent: Option<bool>,
    pub(crate) attachment_drafts: HashMap<ChatId, AttachmentDraft>,
    pub(crate) draft_mentions: HashMap<ChatId, Vec<ComposerMention>>,
    pub search: String,
    pub search_selected: Option<ChatId>,
    pub search_hits: Vec<Message>,
    /// When the text last typed into the chat list's search is scanned for.
    /// Waiting out the typing makes a word cost one scan, not one per letter.
    pub search_due: Option<Instant>,
    /// Normalized forms of the names and previews the chat list's search
    /// compares, keyed by the text they came from. Normalizing ICU text costs
    /// microseconds, and repeating it for every chat on every frame made the
    /// whole window slow for as long as the search was open.
    pub search_keys: RefCell<HashMap<String, String>>,
    /// The open forwarding picker can outgrow the shared phone formatting cache.
    pub forward_titles: RefCell<HashMap<ChatId, String>>,
    pub typing: HashMap<ChatId, Vec<(String, ChatActivity, Instant)>>,
    pub presence: HashMap<String, crate::app::Presence>,
    pub account_receipts_off: bool,
    pub(crate) avatars: HashMap<String, Option<PathBuf>>,
    pub(crate) avatar_requests: HashSet<String>,
    pub(crate) avatars_full: HashMap<String, Option<PathBuf>>,
    pub(crate) avatar_full_requests: HashSet<String>,
    /// When each picture was last revalidated, by id and size, so opening a
    /// chat again within `AVATAR_REVALIDATE` does not ask WhatsApp again.
    pub(crate) avatar_revalidations: HashMap<(String, bool), Instant>,
    pub(crate) played_told: HashSet<String>,
    /// How far each downloading attachment has got, by chat and message, as
    /// the worker last said.
    pub download_progress: HashMap<ChatId, HashMap<String, u8>>,
    /// Files going out, oldest first, for the strip above the composer.
    pub uploads: Vec<crate::model::Upload>,
    pub stickers: Vec<PathBuf>,
    pub stickers_received: Vec<PathBuf>,
    pub stickers_saved: Vec<PathBuf>,
    pub sticker_packs: Vec<StickerPack>,
    pub stickers_pending: bool,
    pub sticker_import_pending: bool,
    pub sticker_link: String,
    pub poll_draft: PollDraft,
    /// What the location dialog has to read, cleared when it opens.
    pub location_draft: String,
    pub poll_creating: bool,
    pub poll_voting: HashSet<(ChatId, String)>,
    pub contact_edit: Option<(String, String)>,
    pub new_contact_phone: String,
    pub new_contact_name: String,
    pub new_contact_last: String,
    pub new_contact_pending: bool,
    pub(crate) new_contact_sequence: u64,
    pub(crate) new_contact_request: Option<u64>,
    pub(crate) new_contact_dialog_request: Option<u64>,
    /// The group being put together in the New chat dialog, if any.
    pub new_group: Option<crate::new_group::Draft>,
    pub(crate) new_group_sequence: u64,
    /// The `CreateGroup` the window waits for; an earlier one's answer files
    /// its group and opens nothing.
    pub(crate) new_group_request: Option<u64>,
    pub pair_phone: String,
    pub show_archived: bool,
    pub chat_filter: ChatFilter,
    /// The chip the Calls page's history shows.
    pub call_filter: crate::model::CallFilter,
    pub labels: Vec<Label>,
    /// Starred messages, newest star first, and whether the left panel lists
    /// them instead of the chats.
    pub starred: Vec<crate::archive::Starred>,
    pub show_starred: bool,
    /// Ids of the starred messages of each chat, for the mark in the
    /// conversation. Filled when a chat opens and on every confirmed star.
    pub stars: HashMap<ChatId, HashSet<String>>,
    /// Ids of each chat's pinned messages, for its menu and its bubble mark.
    pub pins: HashMap<ChatId, HashSet<String>>,
    /// Active pins of each chat, for the line under its header.
    pub chat_pins: HashMap<ChatId, Vec<crate::archive::Pinned>>,
    /// A starred row asked to reply: the quote starts once the message it
    /// points at is loaded, because the composer drops a quote whose message
    /// has not arrived yet.
    pub reply_when_loaded: Option<(ChatId, String)>,
    pub account_privacy: crate::privacy::Snapshot,
    pub blocklist: crate::blocking::Blocklist,
    pub interactive_sending: HashSet<(ChatId, String)>,
    pub group_saving: HashSet<ChatId>,
    /// Chats whose disappearing-timer change is on its way to WhatsApp. The
    /// control stays disabled and the old timer stays visible until it lands.
    pub timer_saving: HashSet<ChatId>,
    pub(crate) reported_online: Option<bool>,
    /// Chats this account may pin; WhatsApp Plus raises it once known.
    pub pin_limit: usize,
    /// The call entries the Calls page lists, newest first, once read.
    pub call_log: Vec<Message>,
    pub call_log_loaded: bool,
    /// The call history row last picked on the Calls page, whose chat shows
    /// beside the list: its chat and its first call.
    pub picked_call: Option<(ChatId, String)>,
    /// Whether the new-call list covers the call history.
    pub new_call: bool,
    /// What the Calls list's search field holds.
    pub calls_search: String,
    /// What the new-call list's search field holds.
    pub new_call_search: String,
    /// The status updates the Updates page lists, newest first, once read.
    pub statuses: Vec<StatusUpdate>,
    pub statuses_loaded: bool,
    /// The poster whose statuses the viewer shows, and where in them it is.
    pub status_viewer: Option<ChatId>,
    pub status_index: usize,
    /// The video statuses already asked for when the viewer reached them,
    /// so a post drawn every frame asks once.
    pub status_videos_asked: std::collections::HashSet<String>,
    /// Whether the composer for a new status is open, with its text,
    /// background, and picked picture and caption.
    pub status_composing: bool,
    pub status_text: String,
    pub status_background: u32,
    pub status_image: Option<PathBuf>,
    pub status_caption: String,
    /// The post in flight, by its attempt number, with the draft it carries:
    /// kept until its answer, so a failed post leaves the draft to retry and
    /// a late answer to an older attempt changes nothing.
    pub status_posting: Option<(u64, StatusDraft)>,
    /// The last post attempt's number.
    pub status_attempt: u64,
    /// The picture pick asking now: only its answer fills the draft.
    pub status_pick_token: u64,
    /// Participating WhatsApp Communities and their linked subgroups.
    pub communities: Vec<crate::model::CommunityInfo>,
    /// O(1) index mapping subgroup JID -> `(index in communities, is_default_sub_group)`.
    pub community_subgroup_index: HashMap<ChatId, (usize, bool)>,
    /// Whether a community refresh is currently in flight.
    pub communities_loading: bool,
    /// The community currently selected in the Communities tab.
    pub selected_community: Option<ChatId>,
    /// Search text in the Communities tab.
    pub communities_search: String,
    /// Subgroups whose join request is currently in flight.
    pub joining_subgroups: HashSet<ChatId>,
    /// Community subgroup unlinks currently awaiting WhatsApp's reply.
    pub unlinking_subgroups: HashSet<ChatId>,
    /// Transient modal state for creating/managing communities and listing members.
    pub community_ui: CommunityUiState,
}

/// Modal form and member-list state for WhatsApp Community management.
#[derive(Debug)]
pub struct CommunityUiState {
    pub create_name: String,
    pub create_description: String,
    pub create_general: bool,
    pub link_search: String,
    pub link_selected: HashSet<ChatId>,
    pub subgroup_name: String,
    pub subgroup_search: String,
    pub subgroup_selected: HashSet<ChatId>,
    pub unlink_remove_orphans: bool,
    pub edit_name: String,
    pub edit_description: String,
    /// Snapshot of community name when EditCommunityInfo opened, for patch-only saves.
    pub edit_orig_name: String,
    /// Snapshot of community description when EditCommunityInfo opened, for patch-only saves.
    pub edit_orig_description: String,
    /// Newly created community ID held across stale snapshots until its first snapshot arrives.
    pub pending_created_community: Option<ChatId>,
    pub add_members_search: String,
    pub add_members_selected: HashSet<ChatId>,
    pub busy: bool,
    pub request_seq: u64,
    pub pending_request: Option<u64>,
    pub pending_dialog: Option<crate::model::Dialog>,
    pub error: Option<String>,
    pub members_chat: Option<ChatId>,
    pub members_loading: bool,
    pub members_error: Option<String>,
    pub members_search: String,
    pub members: Vec<crate::model::CommunityMember>,
    pub members_request: u64,
}

impl Default for CommunityUiState {
    fn default() -> Self {
        Self {
            create_name: String::new(),
            create_description: String::new(),
            create_general: true,
            link_search: String::new(),
            link_selected: HashSet::new(),
            subgroup_name: String::new(),
            subgroup_search: String::new(),
            subgroup_selected: HashSet::new(),
            unlink_remove_orphans: false,
            edit_name: String::new(),
            edit_description: String::new(),
            edit_orig_name: String::new(),
            edit_orig_description: String::new(),
            pending_created_community: None,
            add_members_search: String::new(),
            add_members_selected: HashSet::new(),
            busy: false,
            request_seq: 0,
            pending_request: None,
            pending_dialog: None,
            error: None,
            members_chat: None,
            members_loading: false,
            members_error: None,
            members_search: String::new(),
            members: Vec::new(),
            members_request: 0,
        }
    }
}

impl CommunityUiState {
    /// Allocates a monotonically increasing request ID for loading community members.
    pub fn next_members_request(&mut self) -> u64 {
        self.members_request = self.members_request.wrapping_add(1).max(1);
        self.members_request
    }

    /// Allocates a monotonically increasing request ID for an in-flight community mutation.
    pub fn start_request(&mut self, dialog: Option<crate::model::Dialog>) -> u64 {
        self.request_seq = self.request_seq.wrapping_add(1).max(1);
        self.busy = true;
        self.pending_request = Some(self.request_seq);
        self.pending_dialog = dialog;
        self.error = None;
        self.request_seq
    }

    /// Completes a request and returns whether the currently open `dialog` still
    /// belongs to that exact request (so it may be closed and reset).
    pub fn finish_request(
        &mut self,
        request: u64,
        current_dialog: Option<&crate::model::Dialog>,
    ) -> bool {
        if self.pending_request != Some(request) {
            return false;
        }
        self.busy = false;
        self.pending_request = None;
        let owns_dialog = self
            .pending_dialog
            .as_ref()
            .is_some_and(|expected| current_dialog == Some(expected));
        self.pending_dialog = None;
        owns_dialog
    }

    /// Resets transient form inputs and errors when opening or closing modals.
    /// Detaches any pending dialog ownership while keeping `busy` and `pending_request`
    /// intact so an in-flight mutation cannot be duplicated or close a newly opened dialog.
    pub fn reset_forms(&mut self) {
        self.create_name.clear();
        self.create_description.clear();
        self.create_general = true;
        self.link_search.clear();
        self.link_selected.clear();
        self.subgroup_name.clear();
        self.subgroup_search.clear();
        self.subgroup_selected.clear();
        self.unlink_remove_orphans = false;
        self.edit_name.clear();
        self.edit_description.clear();
        self.edit_orig_name.clear();
        self.edit_orig_description.clear();
        self.add_members_search.clear();
        self.add_members_selected.clear();
        self.pending_dialog = None;
        self.error = None;
    }

    /// Clears all community modal state and in-flight guards on logout or account reset.
    pub fn clear_all(&mut self) {
        self.reset_forms();
        self.busy = false;
        self.pending_request = None;
        self.pending_dialog = None;
        self.pending_created_community = None;
        self.members_chat = None;
        self.members_loading = false;
        self.members_error = None;
        self.members_search.clear();
        self.members.clear();
    }
}

/// A status draft as the composer holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusDraft {
    pub text: String,
    pub background: u32,
    pub image: Option<PathBuf>,
    pub caption: String,
}

impl Account {
    /// The composer's status draft as it is now.
    pub fn status_draft(&self) -> StatusDraft {
        StatusDraft {
            text: self.status_text.clone(),
            background: self.status_background,
            image: self.status_image.clone(),
            caption: self.status_caption.clone(),
        }
    }

    /// Forgets the status composer's draft once its post is answered.
    pub fn clear_status_draft(&mut self) {
        self.status_text.clear();
        self.status_image = None;
        self.status_caption.clear();
    }

    /// Creates isolated chat, draft and backend state for one linked account.
    pub fn new(
        id: AccountId,
        dirs: AccountDirs,
        settings: AccountSettings,
        backend: Backend,
    ) -> Self {
        let open_chat = settings.last_chat.clone();
        let chat_filter = match settings
            .list_filter
            .as_deref()
            .and_then(crate::model::ListFilter::parse)
        {
            Some(crate::model::ListFilter::Chip(chip)) => chip,
            _ => ChatFilter::All,
        };
        let call_filter = crate::model::CallFilter::parse(settings.call_filter.as_deref());
        Self {
            id,
            dirs,
            settings,
            settings_dirty: false,
            backend,
            link: LinkStatus::Starting,
            syncing: false,
            sync_percent: None,
            me: None,
            me_lid: None,
            me_name: None,
            me_about: None,
            link_previews_disabled: false,
            phone_silent: None,
            chats: Vec::new(),
            contacts: HashMap::new(),
            conversations: HashMap::new(),
            open_chat,
            prefetch_sent: None,
            scroll_chat_into_view: None,
            drafts: HashMap::new(),
            open_draft_priority: false,
            storage_stats: None,
            storage_token: 0,
            storage_clearing: false,
            chat_export: None,
            chat_export_sequence: 0,
            chat_export_allowed_sent: None,
            draft_mentions: HashMap::new(),
            attachment_drafts: HashMap::new(),
            search: String::new(),
            search_selected: None,
            search_hits: Vec::new(),
            search_due: None,
            search_keys: RefCell::new(HashMap::new()),
            forward_titles: RefCell::default(),
            typing: HashMap::new(),
            presence: HashMap::new(),
            account_receipts_off: false,
            avatars: HashMap::new(),
            avatar_requests: HashSet::new(),
            avatars_full: HashMap::new(),
            avatar_full_requests: HashSet::new(),
            avatar_revalidations: HashMap::new(),
            played_told: HashSet::new(),
            download_progress: HashMap::new(),
            uploads: Vec::new(),
            stickers: Vec::new(),
            stickers_received: Vec::new(),
            stickers_saved: Vec::new(),
            sticker_packs: Vec::new(),
            stickers_pending: false,
            sticker_import_pending: false,
            sticker_link: String::new(),
            poll_draft: Default::default(),
            location_draft: String::new(),
            poll_creating: false,
            poll_voting: HashSet::new(),
            contact_edit: None,
            new_contact_phone: String::new(),
            new_contact_name: String::new(),
            new_contact_last: String::new(),
            new_contact_pending: false,
            new_contact_sequence: 0,
            new_contact_request: None,
            new_contact_dialog_request: None,
            new_group: None,
            new_group_sequence: 0,
            new_group_request: None,
            pair_phone: String::new(),
            show_archived: false,
            chat_filter,
            call_filter,
            labels: Vec::new(),
            starred: Vec::new(),
            show_starred: false,
            stars: HashMap::new(),
            pins: HashMap::new(),
            chat_pins: HashMap::new(),
            reply_when_loaded: None,
            account_privacy: crate::privacy::Snapshot::default(),
            blocklist: Default::default(),
            interactive_sending: HashSet::new(),
            group_saving: HashSet::new(),
            timer_saving: HashSet::new(),
            reported_online: None,
            pin_limit: crate::backend::PINNED_CHATS,
            call_log: Vec::new(),
            call_log_loaded: false,
            picked_call: None,
            new_call: false,
            calls_search: String::new(),
            new_call_search: String::new(),
            statuses: Vec::new(),
            statuses_loaded: false,
            status_viewer: None,
            status_index: 0,
            status_videos_asked: std::collections::HashSet::new(),
            status_composing: false,
            status_text: String::new(),
            status_background: crate::ui::updates::BACKGROUNDS[0],
            status_image: None,
            status_caption: String::new(),
            status_posting: None,
            status_attempt: 0,
            status_pick_token: 0,
            communities: Vec::new(),
            community_subgroup_index: HashMap::new(),
            communities_loading: false,
            selected_community: None,
            communities_search: String::new(),
            joining_subgroups: HashSet::new(),
            unlinking_subgroups: HashSet::new(),
            community_ui: CommunityUiState::default(),
        }
    }

    /// Opens a live account from disk, migrating older global fields onto account 1.
    pub fn spawn(
        app_dirs: &AppDirs,
        id: AccountId,
        legacy: &crate::settings::Settings,
        waker: &Waker,
    ) -> std::io::Result<Self> {
        let dirs = app_dirs.account(&id);
        dirs.ensure()?;
        let path = dirs.settings_file();
        let mut settings = if path.exists() {
            AccountSettings::load(&path)
        } else if id.as_str() == "1" {
            // Only `App::new` spawns account 1 (an added account is numbered
            // 2 or higher), before the window's thread is marked, so this
            // write may wait for the disk and still fail the start.
            let migrated = AccountSettings::from_legacy(legacy);
            migrated.save(&path)?;
            migrated
        } else {
            AccountSettings::default()
        };
        resolve_wallpaper_path(&dirs, &mut settings);
        // The worker's own words start in the interface's language, read the
        // same way the window reads it: no command can reach it that early.
        let locale = crate::i18n::resolve(legacy.interface_language);
        let backend = Backend::spawn(dirs.clone(), locale, waker.clone());
        Ok(Self::new(id, dirs, settings, backend))
    }

    pub fn detached(
        app_dirs: &AppDirs,
        id: AccountId,
        settings: AccountSettings,
    ) -> std::io::Result<(Self, std::sync::mpsc::Sender<crate::backend::Event>)> {
        let dirs = app_dirs.account(&id);
        dirs.ensure()?;
        let (backend, events) = Backend::detached();
        Ok((Self::new(id, dirs, settings, backend), events))
    }

    /// Whether the device has linked data, including while offline.
    pub fn is_linked(&self) -> bool {
        matches!(
            self.link,
            LinkStatus::Connected | LinkStatus::Connecting | LinkStatus::Disconnected { .. }
        ) || (!self.chats.is_empty() && !matches!(self.link, LinkStatus::LoggedOut))
    }

    /// The taskbar count: unarchived, unmuted, unlocked chats that look
    /// unread. WhatsApp counts chats here, not the messages inside them.
    pub fn unread_chat_count(&self) -> u32 {
        let now = crate::util::now();
        let chats = self
            .chats
            .iter()
            .filter(|chat| {
                !chat.archived && !chat.locked && !chat.muted(now) && chat.looks_unread()
            })
            .count();
        u32::try_from(chats).unwrap_or(u32::MAX)
    }

    /// The name the switcher shows: the profile name, else the number,
    /// else "Account" and its number here.
    pub fn display_label(&self, locale: crate::i18n::Locale) -> String {
        if let Some(name) = self
            .me_name
            .as_deref()
            .filter(|name| !name.trim().is_empty())
        {
            return name.trim().to_owned();
        }
        if let Some(phone) = self.phone() {
            return phone;
        }
        crate::i18n::gettext(locale, "Account {id}").replace("{id}", self.id.as_str())
    }

    /// Returns or requests a cached profile picture from this account.
    pub fn avatar(&mut self, id: &str) -> Option<PathBuf> {
        if let Some(known) = self.avatars.get(id) {
            return known.clone();
        }
        if self.avatar_requests.insert(id.to_owned()) {
            self.backend.send(crate::backend::Command::FetchAvatar {
                id: id.to_owned(),
                full: false,
                force: false,
            });
        }
        None
    }

    /// Asks WhatsApp for a chat's picture again when the remembered copy is
    /// old, so a picture changed on the phone shows without waiting out the
    /// cache. A forced lookup shows the cached picture first, and opening the
    /// chat again within `AVATAR_REVALIDATE` does not ask again (#1062).
    pub fn revalidate_avatar(&mut self, id: &str, full: bool, now: Instant) {
        let remembered = if full {
            &self.avatars_full
        } else {
            &self.avatars
        };
        let age = remembered
            .get(id)
            .and_then(Option::as_ref)
            .and_then(|path| path.metadata().ok())
            .and_then(|metadata| metadata.modified().ok())
            .and_then(|modified| modified.elapsed().ok());
        if age.is_some_and(|age| age < AVATAR_REVALIDATE) {
            return;
        }
        if self
            .avatar_revalidations
            .get(&(id.to_owned(), full))
            .is_some_and(|last| now.duration_since(*last) < AVATAR_REVALIDATE)
        {
            return;
        }
        self.avatar_revalidations.insert((id.to_owned(), full), now);
        let requests = if full {
            &mut self.avatar_full_requests
        } else {
            &mut self.avatar_requests
        };
        requests.insert(id.to_owned());
        self.backend.send(crate::backend::Command::FetchAvatar {
            id: id.to_owned(),
            full,
            force: true,
        });
    }

    /// Our phone number, formatted, once WhatsApp has told us.
    pub fn phone(&self) -> Option<String> {
        let me = self.me.as_deref()?;
        crate::model::phone_of(me).map(crate::util::phone)
    }

    pub fn mark_settings_dirty(&mut self) {
        self.settings_dirty = true;
    }

    /// Hands the account's settings to the app's file writer.
    pub fn save_settings(&mut self, files: &fastframe_file::Writer) {
        self.settings_dirty = false;
        if let Err(error) = self.settings.save_to(files, &self.dirs.settings_file()) {
            log::warn!("could not save account settings: {error}");
        }
    }
}

fn resolve_wallpaper_path(dirs: &AccountDirs, settings: &mut AccountSettings) {
    if settings
        .wallpaper_image
        .as_ref()
        .is_some_and(|path| path.exists())
    {
        return;
    }
    for extension in ["jpg", "png", "webp", "gif"] {
        let path = dirs.wallpaper_file(extension);
        if path.exists() {
            settings.wallpaper_image = Some(path);
            return;
        }
    }
    if settings
        .wallpaper_image
        .as_ref()
        .is_some_and(|path| !path.exists())
    {
        settings.wallpaper_image = None;
    }
}

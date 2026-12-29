---
title: Using ZapFast
description: Send messages, open chats from links, and use attachments, interactive messages, voice messages, and keyboard shortcuts.
redirect_from:
  - /using-fastsapp/
nav_order: 3
---

## Writing

Undo and redo in the message field apply to its current chat and account.
Switching chats or accounts, closing a chat, or unlinking clears the editor's
undo history. Saved drafts remain available when you return to their chat.

ZapFast reconnects by itself after a lost connection, within about five
seconds once it notices. Text refused while offline goes back to its chat's
composer, unless that chat already has other text there.

A new connection error replaces the previous warning for that account.
When the account reconnects, ZapFast clears the warning unless another
account still has the same error. ZapFast shows at most three error
notifications at a time, so other errors can push an older warning off
the screen before the account reconnects.

Enter sends and Shift+Enter adds a line. Turn off **Enter sends** in Settings
to make Enter add a line and send with Ctrl+Enter (Command+Enter on macOS).
The text cursor blinks at the rate your system sets (Keyboard settings on
Windows, the desktop's own settings on GNOME and KDE), or stays steady if you
turned blinking off there. After five seconds without input, it stays visible
without blinking; it starts blinking again when you use the window.
The emoji picker stays open while you choose emoji and closes when you send
the text. Its search field finds emoji by name, by shortcode, and by
English keyword. Press `Ctrl+.` or `Ctrl+;` in the message field (Control on
macOS too) to open it with its search focused, as in GTK apps; Escape returns to
the message. Typing `:` and at least two letters of a name (`:smi`) suggests
emoji: arrow keys choose, Enter or Tab inserts, and Escape or a space leaves
the text as typed. A single letter after the colon suggests nothing, so
emoticons such as `:D` and `:P` send as typed.
`*bold*`, `_italic_`, `~strike~`, and ```` ```monospace ```` ```` format
like WhatsApp, and a message of nothing but emoji shows large. The composer
shows the formatting as you type, with the markers dimmed. Right-click in the
composer (or press Shift+F10 while it is focused) for **Cut**, **Copy**,
**Select all** and **Paste**. Cut and Copy need a selection; Select all and
Paste are always available, and Paste here stages copied files and pictures the
same way Ctrl+V (Command+V on macOS) does. Below them are the formatting items:
select text for **Bold** (`Ctrl+B`, Command+B on macOS), **Italic** (`Ctrl+I`,
Command+I on macOS), **Strikethrough**, or **Monospace**. Choose one again to
take it off. Without a selection `Ctrl+B` hides the chat list.
Spaces at the edges of the selection stay outside the markers, and bold, italic
and strikethrough mark each selected line. Formatting keeps the text selected
and can be undone.
A line beginning with `> ` (greater-than and a space) is a block quote.
Without the space, text such as `>.<` stays literal.
Paste with Ctrl+V (Command+V on macOS) or Shift+Insert, as in other Linux
applications. Both paste the clipboard's text; a picture or copied files on the
clipboard are staged instead, and the text that came with them stays out of the
draft.
Use Ctrl+Shift+V (Option+Shift+Command+V on macOS) to paste only text, even when
the clipboard also offers a picture or copied files. If there is no text,
this shortcut inserts nothing.
Mentions in a group are written with `@`. Select a person's mention in a
message body to open their contact info panel, even when the person isn't in
your contacts. Suggestions ignore accents and
case, so `@jose` offers José. Choose **all** to mention
everyone when the group's member list is available: the message shows `@all`,
highlighted like any other mention.
Portuguese also accepts `@todos`, and each other language accepts its own
word; the sent message still shows `@all`. In a group of more than 32
people, only admins can mention everyone. People are notified as they are
for any mention. Edits update the visible mentions. Editing an existing `@all`
mention does not notify everyone again; adding `@all` in an edit requests a new
notification. Forwarding or quoting an `@all` message does not notify everyone
again. A forwarded message notifies nobody it mentions: each mention is
written out as the name that person has in ZapFast (their contact name, the
name on their profile, or their number).
A group where an unread message mentions you, or everyone, shows **@**
beside its unread count in the chat list, even when muted, and opening it shows
the oldest unread mention. The smiley opens emoji
(searchable), GIFs, and stickers,
including the stickers used on the phone. GIF searches and trending results
load 24 at a time; **Load more** below the grid fetches the next page. A failed
page keeps the earlier results and offers **Retry**; pressing Enter with the
same search also retries that page. GIF search results play when they come into
view and pause when they scroll away. A GIF or sticker that stopped more than
five seconds ago may show its first frame for a moment when it plays again.
In a conversation, holding the pointer over a GIF or animated sticker plays it,
also while another window is in front.

When you write a new text message with a web link and pause, ZapFast fetches
that page, and its picture from wherever the page says it is, directly, through
your proxy if one is set, and shows a preview card above the message box for
the first link. ZapFast ignores title, description and picture tags inside
scripts, styles and HTML comments.
It downloads only the start of the page, up to the end of its head (`</head>`
or `<body`), and never more than 2 MiB. Edits and captions get no card.
The card is sent with the message. ZapFast identifies
itself to the site as ZapFast, and some sites give no preview to apps they do
not recognise, in which case the message goes out with a plain link. ZapFast
never looks up or contacts addresses on this computer or your local network
itself, and refuses links that name one outright. With a proxy set, the proxy
looks up the name instead. Click the cross on the card to send the link without
a preview. If your phone has **Privacy > Advanced > Disable link previews** on,
ZapFast makes no previews either, and it makes none until it has read that
setting from your phone.

Right-click a message to reply, react with any emoji, edit, forward, delete, or
check when it was sent, delivered, and read. Empty space beside a bubble opens
that message's menu too. Only the chat background outside message rows, such as
the space above the first message, offers **Close chat**, which returns to the
chat list as Escape does. Right-click a web or email link inside a message, or
its link preview card, and choose **Copy link** to copy just that address. The
reaction row has a **+** that opens the full emoji picker. When someone reacts
to one of your messages, the chat moves to the top of the list.

A sticker or round video message sent as a reply stays free of a bubble, as
WhatsApp draws it: the quote sits on a small card of its own just above it.

A reply shows a small picture of the photo, video, GIF or sticker you are
answering, both above the message field and in the quote once sent.

A compact badge shows the three most-used reaction emojis and the total count.
Hover for a quick list, or click the badge to see every person grouped by
emoji, each with their emoji at the right when people chose different ones. In
a chat you can send to, click an emoji in the summary at the top of that list
to react with the same emoji (yours is ringed, and clicking it takes your
reaction back), or click **You** in the list to remove your reaction. Members
can react in groups where only admins can post, too. A reaction shows at once;
if WhatsApp does not get it, the one you had before comes back and ZapFast says
so. Editing uses the composer, for your own text messages and the captions of
photos, videos, and documents within 15 minutes of sending (media sent without
a caption cannot gain one). After that, **Edit** stays in the message's menu,
greyed out as **Too late**. Press Escape to cancel. What you were writing
before, and the message it replies to, come back when the edit ends. If an edit
can't be sent, the message keeps its earlier text and the edit opens again with
your new one. If you are in another chat or have started writing something else
by then, choose **Edit** on that message again to find it.

Click your message's time or ticks to see when it was delivered and read, as on
WhatsApp.

Forwarding opens a recipient picker. Its search finds chats by name or number,
ignoring case and accents. Select up to five writable chats, as on
WhatsApp; a message labelled as forwarded many times goes to one chat at a
time. With one chat selected, **Forward** sends it straight away. With
several, **Review recipients** lists them for you to confirm, and **Back**
returns to the picker without losing the selection. If a destination becomes
locked or read-only, ZapFast returns to selection instead of sending a partial
batch. Switching accounts discards the open forwarding selection.
In a large window the dialog takes more of the window, so more recipients fit
at once; it still stays inside a narrow or short one, and searching or changing
the selection does not collapse the list.

Right-click a group message and choose **Reply privately** to open a direct
conversation with its sender while quoting the group message. The quote
survives closing the recipient chat or switching accounts. Locked or
inaccessible source groups hide their quote previews and cannot be used for
sending until authorized again. Deleting the recipient chat discards its
private-reply recovery, including refusals arriving after deletion.

Double-click beside a message, or on its edge, to reply to it. A double-click
on its text still selects the word.

Deleting a message asks which copies to remove. **Delete for everyone** revokes
it through WhatsApp. It is offered for your own messages and, in a group you
administer, for the other members' messages too, within the same time limit;
WhatsApp checks that you are still an admin.

**Delete for me** syncs with your phone and linked devices; other people keep
their copy. This needs a connection, and the local copy disappears only after
WhatsApp accepts the deletion. Phone deletions sync here too, and history
replay cannot restore deleted messages. Interrupted requests remain saved for
that account and retry when it reconnects, including when an acknowledgement
was lost. Unlinking clears those requests. Confirmed deletions whose local
cleanup failed are repaired on restart or reconnect without another network
request. Neither deletion can be undone.

To delete several messages at once, select them (see
[Selecting messages](#selecting-messages)) and choose **Delete…** in the bar
under the chat, or right-click any selected message. **Delete for everyone** is
offered only when every selected message can still be revoked. The
confirmation shows how many messages it deletes, and each is deleted as it
would be on its own.

**Delete chat** and **Clear chat** sync too, as described under
[Chats](#chats).

ZapFast places a message you send at the time WhatsApp's server acknowledged
it, so a reply no longer sorts above it when this computer's clock runs ahead.
Until the server answers, and for a poll, the message keeps this computer's
time.

ZapFast preserves edited replies and the phone's order for messages sent within
the same second when loading history. If an earlier build missed a message or
put nearby messages in the wrong order, right-click a message just after the
affected area and choose **Reload earlier messages**. This asks your phone for
up to 50 messages before that point and merges them into the archive. Edited
history snapshots restore the reply even when the original version was never
stored on this computer. Keep your phone online. Availability depends on what
the phone sends; messages deleted for you stay deleted. This action does not
require unlinking your account or clearing the archive.

## Translating messages

ZapFast checks for an offline translator in the background when it starts.
If it finds none, it hides the translation commands. Restart ZapFast after
installing a translator. A chat with auto-translate already enabled keeps
its saved languages and its **Auto-translate…** menu so you can turn it off.

To translate a chat, open **More** (the three dots in the chat header)
and choose **Auto-translate…**. To translate one message, right-click it
and choose **Translate…**.

- **Translate from** shows the language your Mac detected. Leave it on
  **Detect automatically** to handle each message separately, including in
  multilingual groups. If the guess is wrong, choose the original language.
  A fixed source applies to incoming messages in an auto-translated chat.
- **Translate to** is the language you want to read. The first suggestion
  uses your system's preferred language. ZapFast remembers the last confirmed
  destination per account. If it matches the detected language, ZapFast tries
  the system language again. Two variants of the same language cannot be
  translated into each other.

Search either list by name or language code, such as `pt-PT` for
**Portuguese (Portugal)**. Use the arrow keys and Enter to select a result,
then click **Translate**. Cancelling leaves the chat unchanged.

Click **Show original** under a translation to check the sender's words,
links and formatting. Click **Show translation** to switch that message
back. Check important names and times.

Auto-translate covers new messages and older ones as you scroll to them.
ZapFast remembers your language choices for each chat on this computer,
even after you quit. Translating one message leaves the chat's setting
unchanged. To stop, open **More > Auto-translate…** and click **Turn off**.
This also clears the chat's cached translations.

To reply in the other person's language, type a draft in your reading
language. In an auto-translated chat, a button beside **Send** shows the
reply language, such as **PT**. Click it to translate the text in place.
Review or edit the result, or click **Undo translation** to restore your
draft. Only **Send** or your usual send shortcut sends the message.

The button uses the chat's **Translate from** language. With automatic
detection, ZapFast checks incoming messages or the message you're replying
to. Detected Portuguese uses **Portuguese (Portugal)** when available.
If the language is unclear, choose **Translate from** in **Auto-translate…**.
TranslateLocally needs the reverse language pair installed. Translating a
single message leaves the composer unchanged.

ZapFast keeps recent results in the account's encrypted local archive.
When you scroll back or reopen a chat, it reuses results for unchanged
messages in the same languages. Edits and deletions remove the old results.
Search, notifications, **Copy text**, forwards, exports and the messages
other people see all keep the originals. Only text messages up to 16 KiB
with at least one letter are eligible. Captions, quoted previews and voice
messages stay as they are.

On macOS 26 or later, builds with Apple translation support use Apple's
Translation framework. When you open the language picker, your Mac
checks the selected message or up to six recent incoming texts in the
chat to identify the original language. Short messages can be ambiguous.
If a pair is unavailable,
check **System Settings > General >
Language & Region > Translation Languages** and download both languages
if available. On macOS 26.4 or later ZapFast prefers Apple Intelligence
when available.

On Windows, Linux, older Macs or Mac builds without Apple translation
support, install
[TranslateLocally](https://translatelocally.com/). Download a language pair
in TranslateLocally, then reopen the translation dialog in ZapFast to see it.
ZapFast looks for `translateLocally.exe` in the `translateLocally` folder in
Program Files, `translateLocally` in `/usr/bin` or `/usr/local/bin`, or
`translateLocally.app` in Applications. In **Language pair**, search for
the pair that matches your chat, then click **Translate**. The local
program receives text through a pipe and uses the selected
model for every incoming message in view. This works best when the other
people in the chat use one language. ZapFast never downloads models or
falls back to a translation website.

## Selecting messages

Choose **Select messages** in the chat's menu (the three dots at the top),
**Select** in a message's menu, or Ctrl-click (Command-click on macOS) a
message. As in WhatsApp Web, every message then gets a check box on the left.
Click anywhere on a message's row, its box included, to add or remove it. A
voice message's play button, waveform and speed button keep working, so you
can listen before choosing.
Shift-click adds every message up to the one you click, and a drag adds every
message it passes, scrolling when you hold the pointer at the top or bottom
edge. A drag that starts beside the bubbles, off the text, starts a selection
too. A drag over the text outside a selection still selects the text to copy.
**Forward…** sends the selected messages together, in their original
order, and **Delete…** deletes them all. Unticking the last message keeps the selection open; Escape or the
close button ends it. A batch goes out one message at a time, each starting
once the one before it reached WhatsApp, so a picture cannot overtake the
text that came before it. Deleted or unsupported messages, phone-only content,
polls, and interactive messages cannot be selected or forwarded, so they have
no box. If a selected message is deleted, it leaves the selection automatically.
Keyboard focus outlines the box; screen readers identify its message
by sender, time, and a short summary.

## Starred messages

To star a message, right-click it and choose **Star**; once WhatsApp confirms
it, a small star shows beside the message's time. Stars made on your phone or
another linked device show up here too, and the other way round. Stars made
before your copy of ZapFast followed them are read from the phone once, the
next time it connects. The star near the foot of the rail on the left of the
chat list, above **Archived** and **Settings**, opens **Starred**, which lists
every starred message, newest star first, with its chat's name and when it was
sent. Text shows as written; a photo, video, document, or voice message shows
the same label the chat list uses. Clicking a row opens the chat at that
message, and right-clicking it offers the chat's own menu, including
**Unstar**. Messages from locked chats stay out of the list. Click **Chats** in
the rail, or press Escape, to go back to the chats.

## Pinned messages

You can pin a message for everyone in the chat. Choose **Pin message** in a
message's menu and pick how long it stays pinned: **24 hours**, **7 days**, or
**Always**, until someone unpins it. A chat holds three pins at a time, and ZapFast refuses a fourth
instead of quietly replacing one. A line under the chat's header shows the
newest pin, with a small bar at its left marking how many pins there are and
which one is shown. Click the line to open that message; the line then moves on
to the next pin, so repeated clicks walk through them all. A pinned message
carries a pin beside its time, and the chat shows a notice where the pin was
made, naming who made it when known. ZapFast also restores pins included in the
history your phone shares when you link. A pin leaves when it expires. Deleting
a message here or for everyone removes its pin, even if that pin arrives again
later.

## Stickers

The sticker tab works like WhatsApp's: a row of tabs holds **Recent**
(the clock), **Favorites** (the star), each of your packs, and **+** for
adding more. ZapFast adds **Received** (the speech bubble) after Favorites.
Click a WebP sticker to send it; the picker stays open for the next one. The
sticker shows in the chat at once, with a clock until it has gone out.
Animated stickers play on hover. Lottie (`.was`) stickers received from
WhatsApp also play here; sending and favoriting `.was` require native
wire-format support and are not offered.

The emoji button opens the picker on Emoji, GIFs or Stickers, whichever you
used last.

**Recent** holds the stickers you sent, not the ones you received.
Right-click one to take it out of Recent here and on your phone. A sticker
you sent long ago may be gone from WhatsApp's servers: it joins Recent once
you click it in its chat, which asks your phone for it again.

**Received** holds the stickers people sent you that are already
downloaded, newest first, each once. Stickers already in Recent or
Favorites, and stickers from locked chats, stay out of it.

Right-click a sticker in a chat or the picker to add it to your
**Favorites**. Favorites stay in sync with your phone: a sticker you favorite
or unfavorite on either side follows on the other. Sending an audio sticker
from Favorites includes its sound, which is kept with the favorite on this
computer.

Click a downloaded sticker in a chat to see it on its own, larger and playing
if it is animated, with the name and publisher of its pack when the sticker
carries them, and **Add to favorites** or **Remove from favorites** below it.
Click the sticker or outside it, or press Escape, to close it.

Type in the search field to find stickers by emoji (😂), by a word that names
an emoji ("laugh", "duck"), or by pack name, ignoring case and accents (`cafe`
finds Café). Stickers carry the emojis they
express in their metadata, as WhatsApp's own stickers do.

Under **+**, paste a `signal.art` link from
[signalstickers.org](https://signalstickers.org) (or click **Find packs**), or
open a `.wastickers` file, to import a pack. Signal packs keep each sticker's
emoji. Open a pack's tab and use its delete button to remove it; ZapFast asks
first, since that deletes the pack's files. Packs are stored as WebP files on
your computer.

A WhatsApp sticker pack someone shares in a chat shows its name, publisher,
and size. Click **View stickers** to download and look at it, and **Add to my
stickers** to keep it as a pack here. To share one of your packs, open its tab
and click the send arrow beside its name: it goes to the open chat as a
WhatsApp sticker pack of up to 60 stickers, with each sticker's emojis.
A shared pack or `.wastickers` file is read up to 8 MB per sticker and 64 MB
in all once unpacked; stickers past that are left out.

You can also make packs of your own: type a name under **Make your own** and
click **Create pack**. Right-click any sticker and choose one of your packs in
the menu to add it; a check mark shows the packs it is already in, and
choosing a checked one takes it back out. A pack keeps its own copy of each
sticker, named by the sticker's content, so the same picture is added once
however many chats it came from. Deleting a pack removes its copies and leaves
your favorites and other packs alone.

To make a sticker from a picture, click **Make a sticker from a picture…**
under **+** and choose a PNG, JPEG, WebP, or GIF. Drag the square to choose
the part you want and use **Size** to resize it. A picture with a transparent
background keeps it unless you turn that off, and then the background becomes
white. Type the emojis that describe it, for search here and for WhatsApp's
sticker suggestions, then **Send** it to the open chat or **Add to favorites**.
The sticker is a 512 × 512 WebP under WhatsApp's 100 KB limit.

## Attachments

Paste a picture or copied files, drop files on the window, or select them with
the paperclip.
On Wayland, attachment paste uses the window's native clipboard, including
inside Flatpak without an X11 connection.
A pasted or dropped attachment is ready at once, so the send key sends it even
when pressed straight after pasting, and a quick Ctrl+V tap pastes a picture
just as a held one does. Other text fields, such as search, paste only text,
and nothing is staged while a menu, the picker, a recording, or a full-size
video is open.

You can take files you are dragging to another chat: hold them over that chat
in the list, and it opens after a moment, ready for the drop. It is marked as
read, as when you click it. While you edit a message, record, or select
messages, the open chat stays.

Staged files open a review area below the chat header. The selected photo
is shown large and fitted whole; other files show their name and size. A
picture with a side past the largest texture the graphics card takes (4096
pixels on some) is shown scaled down to that size, as it is in the chat and in
the viewer; the file itself is sent unchanged. Click
a tile along the bottom to review another file, or **+** to add more. The
normal composer stays below the preview for your caption, emoji and mentions;
Send is at the right of the file strip. Enter still follows your send-key
setting. To reply with an attachment, start a reply and then attach the file.
When sending several files, the caption and reply quote belong to the first
one. Hover a tile to remove that file. Click the review area's close button or
press Escape to remove all staged files. If emoji or mention suggestions are
open, Escape closes those first. Press Escape again to remove the files. Any
text, mentions and reply quote stay in the composer.

With exactly one supported photo (JPEG, PNG, or WebP) or one MP4 video staged,
select the **View once** icon (a 1 inside a dashed circle) beside the caption.
It lights up when enabled, and sends the photo or video as a WhatsApp view-once
message. You can still add a caption. The sent message appears as a view-once
placeholder in ZapFast; the recipient opens it on their phone. You can reply to
a view-once message like any other. This option is not available for GIFs,
documents, videos in other formats (which go as documents), or batches of
attachments. If you add more attachments, or a refused send returns to a draft
with other attachments, remove the extras or turn off **View once** before
sending. ZapFast keeps this choice until you switch it off, send, or clear the
draft.

Pictures sent this way become photos, which WhatsApp shows inline. ZapFast
sends a JPEG file as it is, including any metadata in it, such as the place
where it was taken. It encodes other pictures afresh, which leaves their
metadata behind: as a PNG when any part is see-through, so the background stays
clear, and otherwise as a compressed JPEG. To send any picture as it is, choose
**Send as document** in the plus menu beside the message field
instead. The files you select there go as documents with their own name and
bytes, pictures included, and show as files in the review area until you send
them.

Videos go as playable video messages only when they are MP4. WhatsApp does
not deliver a video message in another format, and ZapFast does not convert
videos, so a QuickTime `.mov`, WebM, MKV, or AVI file goes as a document
instead and arrives as the original file. Many recorders write an MP4's index
at its end, which phones refuse to play, so ZapFast moves the index to the
front as it sends the video, without changing its picture or sound.
Audio works the same way as video: MP3, M4A, AAC, AMR, and OGG go as audio
messages, other formats as documents.

Staged attachments stay with their chat, along with their caption and reply,
when you switch chats or accounts, and come back when you return. Unlike text
drafts, they are kept only while ZapFast runs. A refused attachment send goes
back to the chat it was meant for.

Pinned chats stay first. Other chats with unsent text or attachments appear
below the pins once you leave their conversation. Opening a draft, typing,
or clearing it keeps its draft priority until you leave again. Within each
group, chats keep their usual latest-message order. The Favorites chip keeps
the phone's favorites order below pins.

While a file or pasted picture goes out, a strip above the composer names it
and shows how much has been sent and, after the first second, about how long
the rest takes; it leaves when the file has gone, or if the send fails. Its
close button cancels the send, and nothing reaches the chat.

Select a picture in the review area and click **Edit picture** to draw on it,
crop it or turn it before sending. The picture opens over the window with the
tools along the top: **Crop**, **Pen**, **Highlighter**, **Arrow**,
**Rectangle** and **Pixelate**. The first time the editor opens, the pen is
picked, so a drag across the picture draws a line. The pen, highlighter, arrow
and rectangle draw in one of seven colours and three thicknesses, picked under
the picture. Until ZapFast quits, the editor opens with the tool, colour and
thickness you used last. Over the picture, the mouse pointer takes the shape of
the tool, in the colour it draws in.

**Pixelate** turns the region you drag over into coarse blocks, to hide a name
or a number. The blocks show in the colours the sent picture will have; a large
picture shows them in a plain colour for a moment while ZapFast reads it.

**Undo** and **Redo** step through the marks, also with Ctrl+Z and Ctrl+Shift+Z
or Ctrl+Y (Command on macOS).

With **Crop** picked, the region to keep is marked, and you can drag it by its
edges and corners or move it whole. **Turn left** and **Turn right** turn the
picture a quarter at a time, marks included, and **Reset** puts it back the way
it started, without marks. Press Enter or click the check to keep the changes,
or Escape or the close button to leave the picture as it was. Opened from the
keyboard, the editor puts focus on the check (**Keep changes**), Tab moves
between its buttons, and Enter or Space presses the focused one, so Enter on
the close button cancels. Drawing and the crop region work with the pointer
only.

Keeping the changes does not change the file you picked. ZapFast draws the
marks, writes the result beside its other media and sends that one, keeping any
see-through parts of it. Until it is written, the picture cannot be sent:
ZapFast says so and leaves your caption in the composer, so a name you just
pixelated never goes out readable. If the changes cannot be saved, ZapFast says
why and opens the editor again with them, so you can try once more without
redrawing them. If you are in another chat or editing another picture by then,
the picture stays unsent until you edit it again, and save the changes or
discard them. Opening the editor again later starts from your original with the
marks and the crop you chose, so you can still undo a mark or widen the crop
back out without a second pass over the picture.

To send a photo from your camera, choose **Take photo** in the composer's **+**
menu. The camera opens over the window; click
the round button or press Enter to take the photo, or press Escape or the close
button to leave without one. The camera shows you as a mirror does, and the
photo is taken just as shown. The photo goes to the review area and the picture
editor opens on it, so you can draw on it, crop or turn it, then add a caption
and send it as any other picture. ZapFast uses the first camera it finds, and
the camera turns off once the photo is taken, the camera is closed, or you
leave the chat.

Pictures and videos sent as a WhatsApp album appear together in a grid, and so
do four or more photos in a row from one person on one day, without captions,
when each one follows the previous within two minutes.
Otherwise only
items with the same protocol album identity, sender and local calendar date
are grouped. A reply shared by several items appears once above the grid;
different reply targets keep their own previews. If only some items carry
the quoted text, the preview uses one of those copies. The pictures fill the
grid: when their number is odd, the first one takes the whole width.
With automatic downloads on, each item up to 64 MiB downloads as it comes
into view, as a single attachment does.
Under the grid, **Download all** downloads every item that is not on this
computer yet, whatever its size, as clicking each one would, and shows
individual failures; **Save all…** copies downloaded files to a folder
without replacing existing files, named by kind and send time as **Save as…**
names them, with a number added to items sent in the same second. Open an
item to view it individually, and
right-click it to reply to, react to, forward or delete that item alone. A
download that fails marks only its own item; click it to retry.

A document shows its name on up to two lines, so files whose long names start
alike can be told apart. A name longer than that is cut at the end of the
second line; point at the document to see it whole.

Incoming attachments up to 64 MiB download when they enter view if automatic
downloads are on, or on click. Visible stickers download automatically even
when that setting is off. Larger attachments never download on their own:
click one, or choose **Download** in its right-click menu, and it downloads
whatever its size. While it downloads, the ring over it fills as the file
arrives. A download may take longer the larger the file is, at
least two minutes plus one second for every 128 KiB, before it gives up and
offers a retry. If an attachment has expired, ZapFast asks your phone to upload
it again. A live-location share shows the position this linked device received;
WhatsApp sends later positions only to the phone. ZapFast marks when newer
positions are available there, but cannot follow the moving location here.

## Sending a contact

**Send contact** in the plus menu beside the message field opens a list of your
contacts, searchable by name or phone number. Choosing one shows their picture,
name and number and asks before sending: **Send** or Enter sends a contact card
to the chat it names, **Cancel** sends nothing, and Escape goes back to the list.
The card carries the name shown in ZapFast and the phone number, so the receiver
can save the contact or message them. The card does not quote a message, and a
reply you are writing stays as it is.

The list holds your saved contacts and the people you have an unlocked
one-to-one chat with, leaving out yourself, the open chat, and anyone whose phone
number ZapFast does not know. A saved contact stays in the list when its chat is
locked. History sync can record a chat's title as the saved name, so someone you
did not save may count as saved and stay listed with their chat locked.

## Locations

**Send location** in the plus menu beside the message field opens a dialog that
takes a spot as text: a pair of coordinates such as `-23.5505, -46.6333`, or a
link to a spot on Google Maps, Apple Maps, OpenStreetMap, or a `geo:` URI.
Coordinates may be separated by a comma or a space, and written with a dot or a
comma as the decimal mark. The dialog shows the spot and a link to it before
anything is sent, and refuses text it cannot read instead of guessing a place.

ZapFast reads the text on this computer and fetches nothing: no map, no place
name, and no address. Links to other sites are not read, even when they carry
coordinates. Short links such as `maps.app.goo.gl` only say where they lead when
opened online, so the dialog asks for the full link or the coordinates instead;
open the short link in your browser and copy the address it ends up at.

What goes out is a location that stays where it was sent. A position that keeps
moving is shared from the phone only, so a linked device such as ZapFast sends
the spot. It has no place name or address, since ZapFast does not look one up.
If the location cannot be sent, the dialog comes back with the spot in it; if
you have moved to another chat or opened something else since, the coordinates
wait in that chat's message field instead.

A location shows in a chat as a card with a small map, and the place name and
address when the sender's phone sent them (otherwise its coordinates). **Open
in a map** at the foot of the card opens it in your browser.

## Interactive messages

Business templates and button messages show their image or document above the
formatted text, with options in separate rows below the timestamp. Lists open a
grouped choice dialog, and carousels show separate image cards in a horizontal
strip. You can select the message body, use **Copy text** to include its option
labels, and find these messages through search.

- **Web links** have an external-link icon. Click one to open it in your browser,
  or focus it with the keyboard and press Enter.
- **Reply buttons** send the selected response immediately, quoting the original
  message. ZapFast includes the option identifier so the business can recognize
  the choice. Legacy buttons, hydrated templates, and native-flow quick replies
  are supported.
- **Simple lists** open a dialog with section headings and descriptions. Select an
  item to send it. Legacy single-select lists and native-flow `single_select`
  menus are supported. Opening or dismissing the dialog does not send anything.
- **Copy-code buttons** copy the supplied code to your clipboard without sending
  a message.
- **Unavailable options** have a phone icon and muted text. Forms, payments,
  shopping flows, calls, and carousel choices need WhatsApp Web or your phone.
  Hover over an option to see its explanation. Unsupported or incomplete actions
  never send a guessed text response.

Replies require a connection and a writable chat, and cannot be sent to your own
outgoing cards. During a send, the card waits for its result before accepting
another reply. A failed send shows the normal failure status and allows another
attempt.

**Replies from your other devices** appear as ordinary replies, with a quote
when the original message is included.

Images and documents follow the same automatic-download setting, size limit,
and retry behavior as other photos and files. Click a downloaded image or
document to open it. Documents, including PDFs, show their filename; supported
files open in your default app, and other files can be shown in their folder.

| Dark theme | Light theme |
| --- | --- |
| ![Synthetic business message with an image, three reply buttons, a quoted reply, and a website link in the dark theme](/screenshot-interactive-media.png) | ![The same synthetic interactive messages in the light theme](/screenshot-interactive-light.png) |

![Synthetic reply, list-selection, copy-code, and unavailable-form actions](/screenshot-interactive-actions.png)

All screenshots use offline demo content.

Previously unsupported messages are recovered automatically from the local
archive when their original data is available and they have not been edited.
Existing cards gain their supported actions too. You do not need to link again.
Edited messages keep their current text, and downloaded images and documents
stay available.

Embedded videos, carousel documents, and templates containing only
a reference to server-side text still need another client. A **More content in
WhatsApp Web or on your phone** note marks content ZapFast cannot display.
Interactive messages cannot yet be forwarded from ZapFast.

### Lists, polls, and carousels

Lists open a centered dialog, like **Show votes**, with the message's title,
sections, option names, and descriptions.
Click an option or focus it and press Enter to send that selection. Close the
dialog or press Escape to leave without choosing.

Poll options show a result track even before votes arrive, and your selection
has a checkmark. **Show votes** opens participant names and vote times. If phone
history is still arriving, the dialog explains that earlier votes may be missing.
New polls received live start at zero without requesting earlier votes. Polls
received from history or while offline still recover results from the phone.
Polls archived by older builds may also need this recovery because those builds
did not retain whether the poll originally arrived live.

Carousel messages keep each card's image, text, and actions together. The timestamp
sits below the last card when the strip fits. When cards extend beyond the view,
round previous/next arrows appear over the strip. Click an arrow or focus it and
press Enter to move one card at a time. The arrows disappear at their respective
ends; **Shift + mouse wheel** and horizontal touchpad scrolling remain available
over the cards, without a bottom scrollbar. Image downloads follow your automatic-download
setting. Web links and copy-code buttons work; calls and unsupported carousel
reply actions remain unavailable.

| Carousel cards | Poll result details |
| --- | --- |
| ![Synthetic carousel with separate image cards and local actions](/screenshot-carousel.png) | ![Synthetic poll results showing participants and vote times](/screenshot-poll-results.png) |

| Grouped list dialog | Poll selection and results |
| --- | --- |
| ![Synthetic list dialog with section headings, descriptions and option selectors](/screenshot-interactive-list.png) | ![Synthetic poll with vote counts, result tracks and the selected answer](/screenshot-poll-voted.png) |

![Synthetic carousel cards in the light theme](/screenshot-carousel-light.png)

## Videos and photos

Click a video to download it to the local cache and play it in its message,
with sound, a seek bar, a speed chip, and a mute switch; round video messages
play inside their circle. Click the speed chip to cycle 1x, 1.5x, and 2x, as on
voice messages: voices keep their pitch, stereo sound stays stereo, and the
speed stays for the next video until ZapFast quits. Already downloaded videos
play from their local file. Playback
waits for the download to finish; videos over the
[64 MiB automatic download limit](#attachments) download when you click them.
Double-click one, or use the button at the end of its
controls, to play it in the full-window viewer:
Space plays and pauses, the arrows jump five seconds, M mutes, S changes the
speed, and Escape closes the viewer and stops the video. Use **Copy video** in a
video's menu or full-window viewer (`Ctrl+C` / `Cmd+C`) to place the video file
on the clipboard so you can paste it into another chat or app. The built-in
player supports H.264 video in MP4 files; other formats open in your system
player.

GIFs and animated stickers play inside their message. One larger than 4096
pixels on a side, or that needs more than 64 MiB to decode, does not play. A
GIF sent as a video in a codec other than H.264 plays through `ffmpeg` when it
is installed, and only from an MP4, MOV, 3GP, WebM, or Matroska file; ZapFast
lets `ffmpeg` read that local file and nothing else. On Windows, `ffmpeg` runs
without opening a console window.

Click a downloaded JPEG, PNG, or WebP photo to open it in the full-window
viewer, with zoom (wheel, Ctrl+wheel, or a pinch, and a double-click between
fitting the window and the original size; zooming out stops where the photo
fits the window) and **Copy image**. **Open in the
viewer** in a photo's or a video's menu does the same. The chat's photos,
videos and interactive-card images run along the bottom: click one, press the
Left and Right arrow keys, or hover over the viewer and click the previous and
next arrows at the window’s edges to move between them. Photos scale smoothly
when fitted to the window or zoomed out, keep an already-loaded preview on
screen while the full file finishes loading, and preload the next and previous
downloaded photos within the image memory budget so stepping feels immediate.
Downloaded photos and
videos get a small local preview when the message did not include a thumbnail.
Very large sources may keep a placeholder in the strip to limit memory use. In a
group the header names the sender before the group’s own name, so an album that
mixes several people’s pictures says who sent the one on screen; a one-to-one
chat keeps its person’s name. The header replies, reacts, forwards, saves or
downloads, and shows the message in the chat. A click on the
empty space around the picture, at any zoom, or Escape, closes the viewer. It also closes
when its chat is removed, becomes locked outside the unlocked folder, or when
you close the locked folder. **Save as…** in a downloaded attachment's
right-click menu keeps a copy wherever you choose: it starts in your
Downloads folder, then in the folder you last saved to. On Windows, a name you
type without an extension gets the attachment's own. A document keeps the
name it was sent with. Anything else is offered a name with its kind and the
time it was sent, such as `WhatsApp Audio 2026-08-06 at 20.07.49.ogg`, so saved
files of one kind sort by date. One whose send time is unknown keeps the name
ZapFast stored it under. **Show in folder** opens the attachment's folder and
selects the file when the file manager supports it.

A motion photo has a play button in its corner. Click it to download the short
clip to the local cache and play it over the photo, muted and in a loop; click
again to return to the photo. In the viewer, the play button in the header
plays the clip over the photo with sound, and the photo button beside it goes
back. Clips over 64 MiB are not downloaded.

An audio sticker has a speaker in its corner. Click it to download the
sticker's sound to the local cache and play it; click again to stop it.
Opening the sticker large plays its sound too. The sound plays at normal
speed, sends no played receipt, and does not start the next voice message.

## Polls

Choose **Create poll** from the plus menu beside the message field to ask a
question with 2 to 12 answers; turn off **Allow multiple answers** for a
single choice. Click an answer to vote, and click it again to take the vote
back. Creating polls in chats with disappearing messages is not supported
yet.

## Voice messages

Voice messages play in the chat with a seekable waveform; audio files show a
music icon and a seek bar instead. Click or drag along either to seek. Audio longer than
an hour (less for a file with more than two channels or above 48 kHz) does not play in
ZapFast. Pausing releases the sound output so it can
sleep; playing again resumes from the same position. The chip beside the waveform or seek bar
cycles the playback speed between 1x, 1.5x, and 2x. Right-click the
message for every speed, including 1.25x and 1.75x. The choice is remembered
for later messages. A message may start at 1x for a moment, also when you
replay it, while ZapFast prepares the faster sound. To give one chat its own speed, right-click the chat in the
list and pick **Voice message speed**. That chat then always plays at its own
speed, and the chip there changes only that chat. Pick **Default** to follow
the speed of the other chats again. A voice message keeps playing when you
open another chat, with a bar under the header there to pause it, stop it, or
go back to it. With no chat open, the bar sits at the top of the window,
below the window buttons. When a voice message ends, playback carries on
through the voice messages right after it that you have not heard yet, as on the phone;
any other message ends the run. The speaker's pitch stays the same at every
speed. The first play sends
a played receipt, so your phone marks the voice message as heard. With read
receipts off in your account privacy, the receipt goes only to your own
devices and the sender is not told. With **Send read receipts** off in
ZapFast's settings, no played receipt is sent. A voice message you have not
heard yet shows a dot beside its length; it goes away once you play it here or
on another device. A voice message you sent shows a microphone beside its
length instead: grey until it is played, then blue like the read ticks. In a
group it turns blue once everyone has played it. When the composer is empty, the send button becomes a
microphone. Starting a recording stops any voice message that is playing. The
light beside the time turns red, and the time starts, once the
microphone delivers sound: one the system had put to sleep can take a moment to
wake, and anything said before then is not recorded. The pause button stops
recording without ending the take: the time stops, the play button plays back
what you have so far, clicking the waveform jumps to a point in it, and the red
microphone records again. Press Enter or the send
button to send the recording, paused or not, as one voice message, or Escape or
the delete button to discard it. Opening another chat pauses the recording, which
waits in its own chat until you come back. ZapFast raises the volume of quiet recordings.
Starting a reply before recording includes the quoted message.
When someone else records a voice message, a microphone replaces the typing dots.
Their next message ends the dots right away, even when WhatsApp's own "stopped typing" update is lost, including while history is still syncing; a message that arrives late leaves a newer typing state alone.
A voice message or audio file whose download fails says why in its player and
retries when clicked, and the message keeps its width.

## Calls

The phone and camera buttons in a one-to-one chat's header start a voice or a
video call; while that chat has a call, a hang-up button takes their place.
The call screen opens as soon as you press the button and says
**Connecting…** while the call is set up, **Calling…** once it is sent, and
**Ringing…** once the other phone rings, when you also hear a ringback tone.
Hanging up before then cancels the call before it reaches them. An incoming call takes over the
window with the caller's picture and name, and **Accept** and **Decline**. It
also raises a desktop notification and plays a ringtone until it is answered, declined,
or given up, so a window hidden in the tray does not hide the call. If word
that a call ended never arrives (a dropped connection can lose it), a call
still ringing after two minutes is filed as missed, so the next call rings. The
ringtone follows your notification sound: with the sound set to **None**, or
notifications off, a call shows without ringing. A call in a
muted, archived, or locked chat stays as quiet as a message in it. A locked
chat's call waits in a strip at the bottom of the window as "Locked chat" until
you open the locked chats with their code.

During a call the window shows the length of the call, counted from the moment
the two sides are connected, and the controls along the bottom: mute, the
camera, the speaker, and hang up. Mute tells the other side, as on the phone.
The speaker button silences what this computer plays of the call and turns it
back on; unlike mute, the other side is not told, and the next call starts with
sound. The small arrow on the mute, camera and speaker buttons opens a menu of
your microphones, cameras or speakers, with the one in use checked; in a voice
call, the camera picked there is the one turning video on opens. The arrow in the top corner puts the call screen aside: the call
keeps running in a strip at the bottom of the window with **Return to the
call** and a hang-up button, and you can read and write in any chat meanwhile.
Clicking the banner itself (the peer and duration area, not the hang-up
button) also returns to the call.
Escape does the same, and leaves full screen first. Only hanging up ends a
call; closing the window to the tray keeps it running. The computer does not go
to sleep by itself during a call, and the screen stays on in a video call.
Closing the lid or choosing to suspend still puts it to sleep. A call you hang up or
decline leaves the screen at once; one the other side ends, declines, or
misses, or one that could not connect, says so for a second and a half.

In a video call the other side's picture fills the window and yours sits in the
top corner, as a mirror shows you; the other side sees you unmirrored. The
camera button turns your camera off and on; in a voice call it
asks the other side to switch to video, and when they ask, the call screen says
so and the same button answers. A computer without a camera, or with one another
program is using, still takes part in a video call: you see the other side, and
your camera stays off.

Your picture follows the connection. A call starts at a moderate quality and
rises to 720p at 25 frames a second while the other side reports a clean
connection; when it reports loss, or receives much less than ZapFast sends, or
the connection cannot keep up, ZapFast sends a smaller picture rather than one
that freezes. In a one-to-one call some repair data goes with the picture, so
the other side can rebuild a lost packet instead of freezing until the next
full picture; it comes out of the same budget, so the call uses no more of your
connection.

Calls open the microphone, speaker and camera picked in **Settings > Audio and
video**, or the system's default microphone and speaker and the first camera
when nothing is picked there. A call that rings here is answered on the devices
picked when it began to ring, and turning video on in a voice call opens the
picked camera. The arrows' menus move a call to another device while it runs,
without changing Settings or your system's defaults; a device that goes away
falls back to the default, and the call screen says so. Cameras come through
Video4Linux on Linux, AVFoundation on macOS (which asks once for permission),
and Media Foundation on Windows. The Flatpak is allowed its devices for this, since Flatpak has no narrower
permission for cameras. On Linux, YU12 (I420) cameras, including Iriun Webcam,
are read natively without an external converter. Start Iriun on the computer
and connect the phone before selecting its camera in a call.
Calls use your platform's own audio (PipeWire, PulseAudio or ALSA on Linux, Core Audio on
macOS, WASAPI on Windows). ZapFast cancels echo itself, with the echo canceller
browsers use (WebRTC's), so you can call with speakers and a microphone and the
other side does not hear themselves: what the speaker plays is taken back out of
what the microphone picks up before it is sent, including the room's
reverberation, which in a bare room with desk speakers is most of the echo. The
first moments of a call, or of a new device, may let a little echo through while
it learns the room, and while both of you talk at once your voice may come
through a little quieter in a very reverberant room. It
also turns down steady background noise, such as a fan, and raises a quiet
microphone (by at most the same amount voice messages are raised), but it never
changes your system's microphone volume. With headphones there is no echo to
take out and your voice goes out as it is; there is nothing to switch.
The other side's voice is evened out before the speaker plays it: a quiet one is
raised by at most 18 dB (up to 15 dB that adapts to the voice, plus 3 dB
fixed), and a limiter holds a loud one back. This only changes what you hear;
your microphone and what is sent stay as they are.

### Group calls

Group calls are experimental. A group's header has the same call buttons as
a person's, a call to one of your groups rings here as any call does, and a
call link in a message (`call.whatsapp.com/voice/…` or `/video/…`) asks first,
then joins that call with your microphone on, and your camera too for a
`/video/` link. A group call you started on your phone does not ring here when
you invite someone: you are already on that call. Everyone hears everyone, and each person's video gets a tile of its own.
In testing your own video, as the others see it, still stopped for a moment
every few seconds: one-to-one calls rebuild lost video from repair packets,
and group calls do not yet. If WhatsApp has not turned on group calls from a
computer for your account, starting one says so: ask someone in the group to
call it, and answer here.

One call at a time: a call to another of your numbers while one is up is
declined there. With several numbers linked, a call to a number that is not on
screen still rings, under that number's own names.

Every call takes its place among the chat's messages, as on the phone: who
called, voice or video, how long it lasted, or that it was missed, declined, or
not answered. Calls made here are filed when they end, and so are the phone's:
the ones it reports as they happen, the calls missed while ZapFast was closed,
and the call history it sends when the computer is linked. Right-click a call
in a chat to call back from there.

**Calls** in the rail on the left of the chat list (`Ctrl+Shift+2`, Command
on macOS) opens the **Calls** tab, laid out as in WhatsApp: the list shows
every call of the number on screen, newest first, with calls in a row from the
same person folded into one row with a count. Each row says which way the call
went (a missed call's name is red), when, and how it went; a group call's row
also says how many people were on it, when the call's own record names who
took part. Its phone or camera button calls back the same way. The search
field finds calls by name or number. The chips under it show **All** calls or
only the **Missed** ones (calls
to you that nobody answered, group calls included); a search looks among the
calls the chip shows, and ZapFast remembers the chip for each number. The chat
you had open stays beside the list; clicking a row opens that
person's chat there instead, at the call, with the voice and video buttons in
its header. With no chat open, the pane beside the list offers **Start call**.

To clear the list, select **Clear call history** (the trash icon) in the Calls
header and confirm. This clears the list for the current account on this
computer, including calls outside the current search or filter. It leaves call
entries in chats and the history on your phone alone. New calls still appear.
Older versions of ZapFast that don't support clearing the Calls list may still
show those archived calls.

The **New call** button in the list's header (or **Start call**) opens a list
of the people you call most often and all your contacts, searchable by name or
number, each with a voice and a video button. Click **Chats** in the rail,
press `Ctrl+Shift+1`, or press Escape to go back to the chats. Switching
numbers keeps the Calls tab open on the other number's calls. In a narrow
window the list takes the whole window beside the rail, and a picked call's
chat opens over both, with a Back button on the left of its header. Group calls show up in the history
under their group, named by who called; they are started on the phone.

## Updates

**Updates** in the rail (`Ctrl+Shift+3`, Command on macOS) shows the
number's status updates, the stories WhatsApp keeps for 24 hours. Each person
who posted appears once, **My status** first and the rest by their newest
post, with a green ring while there is something you have not seen. Both the
list and the viewer use the name saved in your contacts, if there is one.
Click a row to open their posts and step through them with the arrows on the
post or the left and right arrow keys. A post you see on screen is marked seen
here, and the read receipt goes to the poster when read receipts are on for the
number and its privacy setting allows them, as for chat messages. One you watch
on your phone is marked seen here too. A status you
posted from any of your devices appears under **My status**. A post's picture
downloads in the background. A video downloads once you open its post and
then plays there, with the controls a video in a chat has (pause, seek, sound
and speed); once it ends, click it to play it again. A picture or video that
could not be downloaded offers **Try again** while the post is live. Posts
older than 24 hours disappear on their own, even while the page stays open.

The **New status** button in the list's header opens the composer. Write text
and pick one of the background colours, or add a picture with the picture
button and an optional caption. **Post** sends it to the audience your phone's
status privacy setting names: all contacts, only some, or everyone but some.
A restricted audience that resolves to nobody refuses the post rather than
sending it wider. If your phone has not sent its status privacy setting to
this computer yet, or it excludes someone this computer cannot match to a
contact yet, posting says so rather than guessing who may see it. Replying to
a status is not supported yet.

## Copying

Select and copy any message text. You can begin dragging in the padding around
the text instead of landing precisely on a letter. In long chats, the view
stays in place while you select text. Hold the pointer near the top or bottom
edge to scroll and extend the selection; messages that leave the screen remain
included when you copy. On a touchscreen, dragging a finger over messages
scrolls them instead, and holding a finger on one opens its menu. A selection across messages uses WhatsApp's sharing
format:

```
[18:21, 8/30/2026] Ada Lovelace: Hello from France!
[18:27, 8/30/2026] You: Sure, I will take a look
```

To copy whole messages, choose **Select** from a message's menu (or
Command-click on macOS, Ctrl-click elsewhere), then select the other messages
you want. Press `Cmd+C` on macOS or `Ctrl+C` elsewhere. The clipboard includes
only the selected messages, in chat order, using the same sharing format,
even if some have scrolled off-screen. Attachments contribute a text label and
any caption; their files are not copied. Copying keeps the selection open.

**Copy text** in a message's right-click menu copies the whole message, or only
the words you had selected in it. A whole message is copied with the marks it
was written with, such as `*bold*` or `- item`, so it keeps its formatting when
you paste it into another chat.

On Wayland, copied text stays on the clipboard after the window closes to the
tray, so it can be pasted into other apps while ZapFast keeps running in the
background. This needs a desktop that supports clipboard data-control
(Hyprland, wlroots desktops, KDE, sway). Where it is missing, GNOME among them,
the clipboard is only available while the window is open.

## Chats

To delete a contact, open their **Contact info** and choose **Delete contact**.
They leave your phone's contacts too, and the chat stays. A contact deleted on
the phone loses its saved name in ZapFast as well, and keeps the name they gave
themselves.

Someone without a saved contact or profile name shows as their phone number. In
a group that hides numbers, WhatsApp sends only a masked one such as
`+233∙∙∙∙∙∙42`, and ZapFast shows that until WhatsApp reveals the whole number.

To find a contact in **New chat**, type part of their name or number. Each
word you type matches the start of a word in the name, in order: `will shak`
finds William Shakespeare, and `j d` finds John Doe. A plain part of the name
also works, such as `liam`. The first match is highlighted; press Enter to open
its chat. The list is only as tall as its matches, up to the space the window
leaves.

Connection and history-sync notices appear below the open chat’s header,
leaving the chat list in place. In a narrow window showing only the list,
the notice appears below the list header. Retry and update actions stay
available in the notice.

A narrow window shows the chat list or the open chat, not both. The **Back**
arrow at the left of the chat's header, before its picture, returns to the list,
as Escape does.

You can paste a WhatsApp chat link into **New chat** or the search bar: a
`wa.me`, `api.whatsapp.com`, `web.whatsapp.com/send` or `whatsapp://send` link
with a phone number. **Open chat with** that number appears at the top; click it
or press Enter. The link's `text=` template lands in the composer without being
sent, and never replaces a draft you wrote.

To message someone without saving their number, open **New chat**, choose
**Add contact**, enter the number with its country code, leave the name blank,
and choose **Message**. A leading `+`, spaces, hyphens and brackets are fine;
anything else, such as an extension, is refused rather than dropped. ZapFast
asks WhatsApp whether the number is registered before it opens the chat, and
a failed check can be retried. Add a name instead to save the contact.

A number that starts with `+` or `00` is used as it is. A number typed or
clicked without either is read the way someone in your account's country
would dial it, so a local number such as `06 12 34 56 78` on a French account
gets France's code, and a leading `0` that is part of the number, as on
Italian landlines, stays. Digits that only make sense as an international
number, such as `44 7400 123456`, stay international. When a number makes
sense both ways, the local reading wins only if it starts with your country's
trunk prefix (the `0` or `8` dialled before an area code) or only it can be a
mobile number; otherwise it stays international. A `+` and the country code
always settle it.

To make a group, open **New chat** and choose **New group**. Each contact gets a
check box: search for a name, check the person, and search for the next; the
people you pick appear above the list, and clicking one there takes them off
again; when they fill several rows, they scroll. Choose **Next**, type the
group's name (WhatsApp allows up to 100 characters), optionally choose **Add
group photo** (cropped to a centred square, as the group details' photo is),
and choose **Create**. In a short window the form scrolls, and **Next**,
**Create** and **Back** stay in view below it. You are the
group's admin, and the new group opens straight away. Some people's privacy
settings only let certain contacts add them to groups: when WhatsApp does not
add someone, ZapFast names them after the group is created, and you can send
them the group's invite link from its details. **Back** steps back, unchecking everyone returns to the
contact list, and Escape closes the dialog.

**Leave group**, at the bottom of a group's details, leaves it once you
confirm. A group you left, or one an admin removed you from, stays in your
chats with its messages, and says **You left this group** where the composer
was.

The search bar finds chats by name, number, or latest message; searches all
messages stored on this computer; and finds contacts without an existing chat.
Names match as they do in **New chat**: each word you type can start a word of
the name, in order, so `will shak` finds William Shakespeare. Case and accents
do not matter, in names or in messages: `angela` finds Ângela, `aydin` finds
Aydın, and `voce` finds a message saying "Você". A message matches when it
has every word you type, in any order: `marco boleto` finds "Boleto de março".
Short words also match inside longer ones, so messages with your words exactly
as typed come first, then the others, newest first in each group.
Use `↑`/`↓` to select a matching chat and Enter to open it ready for typing.
Click a message result to jump to it, or a contact to start a chat. Use
`Alt+↑/↓`, or `Ctrl+Shift+[` and `Ctrl+Shift+]` as in WhatsApp, to switch chats
without leaving the composer (Command instead of Ctrl on macOS), and
`Ctrl+1` through `Ctrl+9` to open the chat at that position in the list. Within an open
chat, `PgUp`/`PgDn` scroll by about a page, and `Home`/`End` (or `Ctrl+End`)
jump to the top or the newest message when the input is empty. With text in
the input, they move the text cursor as in any editor.

With a mouse that has them, the **Back** and **Forward** side buttons step
through the places you have visited, as in a browser: between chats, and
between the chat list, Settings, and the wallpaper picker. Forward repeats a
step until you visit something new. The buttons do nothing while a dialog,
menu, or other overlay is open; close it first, with Escape or its own button.

Sending while reading older messages keeps your place. Use the
newest-message button or `End` to return to the latest message when you are
ready. After you send, the chat moves to the top of the chat list, and the list
follows it there when it was already at or near the top. Scrolled further down,
working through older chats, the list keeps your place.
Under the **Favorites** chip, the list keeps the phone's order and stays in place.

While you scroll through a conversation, the day of the first message on screen
stays at the top of the transcript, and fades away a moment after you stop.

A shared contact message shows the name from its vCard and, when the card names
a WhatsApp account, the person's profile picture. **Message** then opens a
private conversation with them and, if they are not already in ZapFast's
contacts, **Add contact** saves them, adding them to
your phone's contacts if you chose that for the last contact you added. Under the
name the card shows the WhatsApp number those buttons use, which is the one
WhatsApp attached to the card even where the card writes another; a card with
only a local number shows that number.

Profile pictures are cached on this computer. Opening a chat asks WhatsApp
for the chat's small picture again when the cached copy is more than 15
minutes old, and the details panel does the same for the full-size picture the
first time it opens for a chat. A changed picture replaces the old one in
place, so the cached copy stays visible until the new one arrives. Each size is
checked at most once every 15 minutes, so reopening chats does not keep asking.
Pictures are asked for a few at a time, and all of them wait a while when
WhatsApp asks to slow down.

A chat with an AI bot takes its name from the bot's profile. Muse has no
profile picture to ask for, and often no name in its profile: ZapFast takes
both from the profile WhatsApp sends for Muse on each connection, as WhatsApp
Web does, and downloads the picture from the address given there, through your
proxy if one is set. When that profile has not arrived yet, Muse's chat keeps
its earlier name and picture, and they are asked for again later.

The contact or group details, opened from the chat header or by right-clicking
a chat in the list, show a chat's disappearing-messages timer, or **Off** once
it has been turned off. Click the timer to choose **Off**, **24 hours**,
**7 days** or **90 days**. Group timers follow the group's settings: when the
group lets members edit its info, any member can change the timer; when only
admins may, only admins can. Members who cannot change it can still see a known
timer. While a timer change is pending, the row is disabled and shows
**Saving…** for both direct chats and groups. Messages you send from ZapFast
follow the timer; messages you receive stay in ZapFast's archive after they
disappear on your other devices.

To block or unblock a person, open their contact info or either chat menu and
choose **Block contact** or **Unblock contact**, then confirm. In Contact info,
the action buttons share centered rows, wrap when they do not fit, and follow
their visual order when navigating with Tab. Blocking keeps the conversation
and its history; the composer shows an **Unblock contact** button and keeps
your unsent draft. Blocked contacts cannot be sent new direct messages or
called from ZapFast. Shared groups are unaffected. Under
**Settings > Privacy > Blocked contacts**, you can also see the account's full
blocked list and unblock people with no chat on this computer.

Changes apply to your WhatsApp account after the server accepts them. ZapFast
refreshes the list when connecting, after blocking or unblocking, and when
opening the blocked list. Changes made on your phone
appear at the next refresh, rather than immediately. A failed lookup keeps the
last confirmed list. Blocking requires WhatsApp's phone/privacy-id mapping;
if it is unavailable, try again or block the person on your phone.

The chips under the search bar narrow the list to **Unread**, **Private**
(one-to-one chats), **Favorites** (in your phone's order), or **Groups**.
Followed channels have their own **Channels** chip. **Archived**, in the rail
on the left above **Settings**, opens the archived chats in the list, and
shows how many of them are unread; with no chat open, Escape goes back to
the chats. A chip with unread chats shows how many it has. Click the active
chip again, or **All**, to see every chat. The filter applies only to this list: search and the archive still show everything.
ZapFast remembers the chip or label each account last showed and comes back
to it at the next start.
As on the phone, the list leaves out people you have never exchanged a
message or call with, though your phone sends their chats along with the
others. One stays listed while it is pinned, a favorite, labeled, unread,
locked, open, or holds an unsent draft. Search still finds them, and the
first message or call brings one into the list.
When the chips do not fit the chat list's width, the row fades at its edge:
scroll it with the mouse wheel or a touchpad. The label row scrolls the same
way.

Right-click **Chats** in the rail (or press Shift+F10 while it is focused) and
choose **Mark all as read** to clear the unread counts and marks of the current
account's chats. Archived chats are left alone unless **Archived** is open, and
locked chats always keep theirs. Read receipts follow your account preference.

Right-click a chat to pin, favorite, archive, mark as unread, or mute it for
eight hours, one week, or indefinitely. These changes also apply on your
phone. **Clear chat** is in this menu and in the chat header's menu; it needs a
connection and asks first. It clears messages on this computer and your phone,
removes cached media from this computer, and keeps the chat and its starred
messages. Clearing a chat on the phone deletes its starred messages here too
only if you chose that there. Media saved in
your configured download folder stays there. **Delete chat** in
the same menu also needs a connection and confirmation. A deleted chat keeps
its mute, so if a new message brings it back it stays quiet. Groups and
channels can be left from the same menu, keeping their history here. `Ctrl+E`
(Command+E on macOS) archives the open chat, or unarchives it from
**Archived**, as in WhatsApp.
Archiving and unarchiving need a connection. The chat moves only after
WhatsApp accepts the change. If syncing fails, ZapFast shows an error and
keeps the last confirmed archive state so you can try again. Failed changes
are not queued.

ZapFast follows your phone's **Keep chats archived** (in WhatsApp's chat
settings): with it off, a new message, received or sent, brings an archived
chat back to the list, as on the phone. Until a phone has sent its setting,
**Keep chats archived** in ZapFast's Settings decides for that account.
Messages older than the archiving, duplicate deliveries, and history replay
leave archived chats in place.

The search icon in a chat's header (`Ctrl+F`) opens a pane listing that
chat's matches, newest first, by the same rules as the search bar. Its
calendar narrows them to one day. The pane lists 80 matches at first; **Show
older matches** below them adds the next 80.

Click the chat header, or choose **Info** in its menu, to open the info panel
beside the chat. It shows the picture, the number or the members, and the
chat's actions. Links in a group's description open when clicked, as they do
in messages. When WhatsApp lets you edit a group's info, change its description with the
pencil beside it, and rename it with the
pencil beside its name and click its photo to view, change or remove it. For a
person, **Rename** changes the name you see; tick **Also save to your phone's
contacts** there to change it on your phone as well. Clicking a
`chat.whatsapp.com` invite link shows the group and joins it without leaving
ZapFast. A private invitation shows the group name and picture on a card, with
the sender’s note below it. Choose **View invite**, then **Join group** to
accept an incoming invitation. Once an invitation expires, the card says
**Invite expired** instead and you can still read the note.

A group's details list its first ten members; when it has more, **View all**
opens a page with every member and a search by name or number. Click a
member to see their details; from there, the back arrow or Escape returns to
that page with your search still in it.

The details of a group you run (as one of its admins) also let you manage it,
as WhatsApp's own apps do:

- **Invite via link** shows the group's `https://chat.whatsapp.com/` link.
  **Copy link** puts it on the clipboard to paste wherever you like, for
  example to gather friends for a call. **Reset link** asks first, then turns
  the old link off and makes a new one: anyone holding the old link can no
  longer join with it. Anyone with the link can join, so share it only with
  people you would add yourself.
- **Add members** opens the same list as **New group**, without the people
  already in it: check the ones to add and choose **Add**. When someone's
  privacy settings do not let you add them, or they left the group recently,
  ZapFast names them; send them the invite link instead.
- **Group permissions** has WhatsApp's switches: whether members (not only
  admins) may edit the group's settings, send messages and add other members,
  and whether admins approve new members before they join. A switch moves
  once WhatsApp accepts the change. Requests to join wait on your phone.
- Each member's row has a **…** menu (also on right-click): **Make group
  admin**, **Dismiss as admin**, and **Remove from group**, which asks first.
  Admins are tagged **Group admin**. The group's creator cannot be dismissed
  or removed.

Members who are not admins see **Add members** and **Invite via link** only
when the group lets every member add people or share its link. ZapFast keeps
the link only while the details are open, never on disk.

**Media, links and docs** in the panel lists the photos and videos, the
documents, and the links shared in the chat, newest first: click a photo or a
document to go to its message, or a link to open it in the browser.
The square thumbnails here and along the media viewer's bottom edge show a
centered crop without stretching the picture; opening it shows the full image.
Press Escape to go back to the overview, and again to close the panel. Drag its
edge to change its width. The conversation narrows beside the panel, and when the
window is too tight for the chat list as well, the list steps aside until the
panel closes. In a narrow window the panel is a page of its own: **Back**
returns to the chat. A locked
chat's media is listed only while the locked folder is open.

A person's details also list the groups you are both in, under a heading
such as **3 groups in common**: click one to open it. The first five show
at first, and **View all** shows the rest. Groups you left and locked chats
are not listed.

The panel also shows a group's description. You can select and copy its text,
and a long description shows its first six lines and **Read more** for the
rest. To change the description, use your phone.

## Links

A phone number in a message is a link: clicking it offers to start a chat
with that number or to copy the number as it is written.

ZapFast registers the `whatsapp:` and `wa:` schemes, so a link that names a
chat opens that chat here. This works from a terminal, a script, or anything
else that hands a link to the desktop. On Windows the `.msi` installer
registers `whatsapp:` links, unless another program already opens them; a
copy run from the `.zip` registers nothing.

If another program opens these links, you can hand them to ZapFast. On Linux,
run:

```sh
xdg-mime default zapfast.desktop x-scheme-handler/whatsapp x-scheme-handler/wa
```

For the Flatpak, write `rocks.zapfast.ZapFast.desktop` instead of
`zapfast.desktop`. On Windows, ZapFast's installer never takes the links from
another program: remove that program first, then run the installer again. On
macOS, ZapFast does not open these links yet.

```sh
xdg-open 'whatsapp://send?phone=20123456789'
zapfast 'https://wa.me/20123456789?text=Invoice%20%23123%20is%20attached'
zapfast +20123456789
zapfast 'https://chat.whatsapp.com/AbCdEf1234567890XyZ'
```

A number on its own, a `wa.me` or `api.whatsapp.com` link, and the
`whatsapp://send?phone=` URI all name the same chat. A `text=` template, which
most shared links carry, lands in the composer without being sent, so you can
edit it or add to it before sending. The composer keeps whatever you were
already typing, and a chat with unsent text of your own keeps it: a template
never replaces a draft you wrote.

A `chat.whatsapp.com` group invite link given to `zapfast` shows the same
invite as clicking it in a message: the group is looked up, and you choose
whether to join.

When ZapFast is already running the link brings its window forward on that
chat rather than starting a second copy, and when it is not it starts and
opens the chat. A running copy of an older ZapFast that cannot open the link
only brings its window forward, and the command says so: quit it and run the
command again. While the app lock is up links wait for the unlock rather than
opening anything the lock hides, and then open in the order they arrived.

A `https://wa.me/...` link opened in a browser still opens WhatsApp Web: the
desktop decides what a web link means, and a browser cannot be told to hand
one link to another app. Use the `whatsapp:` form, or `zapfast`, for that.

An unreadable argument opens nothing and says so, rather than opening a chat
it guessed at.

## Locked chats

**Lock chat** in a chat's right-click menu moves it into a locked folder: it
leaves the chat list, search, and the unread count, and never raises a
notification. The lock syncs with your phone and other linked devices.

Choose **Locked** in the rail on the left, above **Settings**, and type your
local code to open
them; the first time, ZapFast offers to set one up. The code is separate from
your phone's and adds no encryption beyond the encrypted message archive.
Leaving the tab, changing the code, or closing the window hides them again.

## Labels

Labels are yours alone. They stay on this computer, they never reach your phone,
and nobody else sees them. They are not WhatsApp Business labels, and ZapFast
does not read or change those. Open **Labels** in any chat's right-click menu
and choose **Manage labels…** to make one, with a name and one of the offered
colours. ZapFast keeps up to twenty.

A chat can wear several labels at once. The **Labels** submenu of a chat's
right-click menu lists them, with a checkmark beside the ones the chat wears;
click one to add or remove it. Deleting a label takes it off every chat and
nothing else; the chats keep their messages.

Once a label exists, a row of label chips appears under the other chips, one
per label, with its colour and the number of unread chats wearing it, followed
by a **+** that opens the label manager. Pick a label to list only the chats
wearing it, channels included. A label is one more chip: picking it lets go of
**Unread** or **Groups**, and picking one of those lets go of the label. Like
the other chips, it does not narrow search or the archive. Click the active
label chip again, or **All**, to see every chat.

A thin rail runs down the left of the chat list: **Chats**, **Calls**,
**Updates** and **Communities** (`Ctrl+Shift+1` to `Ctrl+Shift+4`, Command on
macOS) at the top; **Unread in every account** (while two or more numbers are
linked), **Starred**, **Archived** and **Locked** (while you have archived or
locked chats), **Settings**, and your own picture (the account switcher) at the
bottom. The one on screen is lit. The chat list's header keeps its title, **New
chat**, and the button beside it (`Ctrl+B`), which hides the list: the chats'
avatars then fill the rail between its top and bottom buttons. Unread chats
show their badge, hovering names a chat, clicking opens it, and `Ctrl+B` or
the button under the top buttons brings the full list back.
In a short window, scroll the rail to reach its lower buttons. Tab and
Shift+Tab bring the focused button into view, too.

Each row in the chat list previews the latest message with a small icon for
calls, documents, photos, videos, voice messages, and other media, dropping
redundant prefixes such as `Document: ` when a file name or caption follows.
Missed and unanswered calls show a red missed-call icon and label.

## Communities

**Communities** in the rail lists the WhatsApp Communities you belong to:
each community, its **Announcements** group, and the groups of it you were
active in last, with **View all** for the rest. ZapFast reads your communities
and their groups from WhatsApp when it connects and keeps them in the
account's archive; the refresh button in the list's header reads them again.

- Click **Announcements** or a group to open its chat beside the list, or a
  group you have not joined to join it. Click a community to see its
  description and every group, with **Join** beside the ones you are not in.
- Communities are listed by the latest activity in their groups. Right-click
  one, or press `Shift+F10` on its row, and choose **Pin community** to keep it
  at the top with a pin on its row. **Move up** and **Move down** in the same
  menu order the pinned ones.
- Click the arrow at the end of a community's row, or choose **Collapse** in
  its menu, to fold its groups away, and **Expand** to show them again. A
  search shows matching groups in collapsed communities too.
- Pins and collapsed communities are kept on this computer only, for each
  account. They do not sync with your phone, and unlinking the account forgets
  them.
- In a group or Announcements chat of a community, the **Community** button
  in the chat's header switches between its groups or opens the community,
  and **Group info** (or **Community info**) shows a **Community** card.
- In the chat list, a community's groups and Announcements carry a small
  badge with the community's name at the end of their name line; hovering a
  shortened badge shows the full name. The community itself is not a chat, so
  it appears only under **Communities**.
- ZapFast cannot create communities.

## Notifications and the tray

Closing the window keeps ZapFast linked in the tray, unless **Keep running when
the window closes** is off, which also leaves out the tray icon. On macOS,
closing the window always keeps ZapFast running in the Dock, as other Mac apps
do: click the Dock icon to reopen the window, and turn off **Show in the menu
bar** if you do not want the menu bar icon. With the icon, click it to open its
menu, then choose **Show or hide ZapFast**. On Linux and Windows, click the tray icon to reopen it, and click it
again to hide a window that is in front. Launching the
app again reopens the window on every platform. To quit, use **Quit** in the
tray menu, or **Quit** in the Dock icon's menu on macOS, or on Linux **Quit ZapFast** in the
launcher's right-click menu (KDE Plasma's task manager and application menu,
GNOME's Dash). `Ctrl+Q` (`Command+Q` on macOS) also quits. Adding Alt does
not quit, so `Ctrl+Alt+Q` / `AltGr+Q` stays available for typing `@` on
keyboard layouts that use it. On every platform, `zapfast quit` in a terminal or a script quits
the running copy the same way, and does nothing when none runs. A copy from
before this command is left running, and the command says so and fails.
With several numbers linked, a notification's title also names the number it
came to. The tray icon shows how many chats are unread, up to 9+. On Linux and
Windows it is in colour, which reads on a dark and a light panel; **Settings >
System > Tray icon** makes it white or black instead. On macOS the menu bar
draws it black or white to match itself. Launchers that support
the Unity Launcher API
show the unread count as a badge on the app icon: KDE Plasma's taskbar, with
**Show badges** enabled in the Task Manager settings, and GNOME's Dash to Dock
or Dash to Panel. Windows overlays a compact unread-message count on ZapFast's
taskbar button while the window is open, using `99+` above 99. Windows must use
its regular taskbar icon size for overlays to appear. The count
does not count toasts remaining in Windows notification history. On macOS, the
Dock icon shows the number of unread chats in a red badge. The icon and
badge stay with the app when its window is closed and reopened. A macOS
source build run through Cargo uses ZapFast's icon too. Starting hidden
lets you open the first window from the menu-bar menu. On Linux and
Windows, notifications show the chat picture. On Linux, Windows, and macOS, a
click on a notification opens the chat at the message it announced. This holds for the 32 most recent tracked notifications on all three platforms;
older notifications remain in system history without a message click listener.
On Linux, when the click brings the window back from the tray, or reopens it
on Wayland to bring it forward, the window uses the activation token the
desktop sent with the click, so GNOME's busy cursor stops as soon as it
appears.
Reading a chat removes its tracked notifications, including Windows toasts.
New message notifications wait briefly (about one second) for read sync from
your phone or another linked device so a chat you are already reading elsewhere
stays quiet.
On Windows, while every display is off, ZapFast leaves new-message notifications
to the phone instead of queuing desktop banners to appear when the display turns on.
Fastframe provides the same delivery and cancellation interface on each platform. macOS
asks once for permission to show notifications. On Linux, a notification that arrives while the
window is open behind others also highlights ZapFast in the taskbar until you
switch to it. GNOME and Hyprland get no highlight: GNOME would show a second
notice, and Hyprland can bring the window to the front instead. Muted chats do not send notifications, and
archived chats stay quiet while they remain archived, except when someone mentions
you or replies to you in a group. You can change both settings.
With several numbers linked, turning a mouse wheel over your picture moves to
the next or previous number. The bell beside a number in the account switcher
mutes all of that number's notifications while it stays connected, and leaves
its unread chats out of the app icon's badge, as a muted chat's are. With
notifications off for every number, the badge counts them all.
Each number keeps its own theme: the one picked in **Settings > Appearance**
applies to the number on screen, and switching numbers switches the theme. A
number linked later starts in the theme on screen, and the lock screen shows
the theme of the number last on screen. A theme written to `settings.json`
while ZapFast is closed becomes the theme of the number it opens on.
To keep messages off the screen, turn off **Show message content in
notifications** in Settings: notifications then say only "New message". A chat
with a sound of its own keeps it, except while ZapFast is locked.
Messages that arrive within 5 seconds of a chat's notification make no new
notification or sound, so a burst of messages announces itself once; in a group,
a mention of you or a reply to you still makes its own notification, even when
the group is muted or archived.
To hear less from busy chats, set **Limit repeat notifications** in
**Settings > Notifications** to direct messages, groups, or both: a chat then
sends one notification, then stays quiet for 10 minutes or until you read it,
here or on another device. In a group, a mention of you or a reply to you always notifies.

Press `Ctrl+/` or click the keyboard button under the composer to list all
shortcuts.

## Screen readers

ZapFast announces confirmations, errors, connection changes and history loading
through the screen reader without moving focus. While the app is locked, only
connection and history changes are announced.

Each message, or album, is exposed as one item that reads its sender, text,
time and delivery status, then any quote, forward, edit and reactions; the
first message of a day starts with the day and the first unread one with
Unread.

The messages form one list, named for the chat, such as "Messages with Ada" or
"Messages in Rust Berlin", and each message, or album, reports its position in
it. The list is a single Tab stop: Alt+2 (Control+2 on macOS) also moves there.
In the list, Up and Down move one item, Home and End go to the oldest loaded
and the newest message, and PgUp and PgDn move about a screen; Home on the
oldest loaded message loads older history. The current message stays put when
new messages arrive, and follows when ZapFast itself takes you to a message:
the next voice message playing on, a quoted message, or a search result. After
keyboard navigation it is outlined like any other focused control.

Shift+F10 opens the current message's menu with focus on its first item; Tab,
Shift+Tab, Up and Down move through the menu, and Escape closes it and returns
to the list. The Applications key does not work yet: egui does not report it.
In this menu, as in any other, typing a letter moves to the next item whose
name starts with it without choosing it, and the same letter again moves on.
Opened from the keyboard, the menu also lists a card's buttons and a group
invitation's **View invite**, so none of them needs the pointer, and what is about the message rather than in it: going to
the replied message and the sender's info in a group. The right-click menu is
unchanged. In the list, R replies to the current message and moves to the
message input, E reacts to it, C copies its text (or a downloaded picture), F
forwards it, G goes to the message it replies to, Delete (on a Mac, Delete or
Fn+Delete) asks to delete it for you, and Shift+Delete asks to delete it for
everyone, with the same dialog as the menu, when that is allowed; otherwise it
says why.
These keys wait while the chat selects messages. A call in the chat has only a
menu to call back, which Space and Enter open too.

In the chat view, Tab moves through the message input and its buttons, phone
numbers in messages, chat search, the chat info panel, the message list, the
rail, the chat list's header, search and the chat filters, then returns to the
input. Shift+Tab goes back; hidden controls are skipped. Single messages,
reactions and chat rows are not stops. The React, Reply and Forward buttons
that appear beside a hovered message are for the pointer only; keyboard and
screen-reader users reach them from the message menu. Alt+Up/Down switches
conversations.

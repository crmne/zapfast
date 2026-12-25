//! Account-owned export lifetime; file work uses its own read-only archive connection.
use super::*;
use crate::archive::chat_export::Counts;
use anyhow::Context;
use std::sync::atomic::{AtomicBool, Ordering};

/// What a failed export says, in the interface's language. The archive names
/// its own refusals in English, since it has no language; the rest is what
/// the system wrote.
fn chat_export_failure(locale: crate::i18n::Locale, failure: &str) -> String {
    match failure {
        "The archive is unavailable" => {
            crate::i18n::gettext(locale, "The archive is unavailable").into_owned()
        }
        "This chat is no longer available" => {
            crate::i18n::gettext(locale, "This chat is no longer available").into_owned()
        }
        "Locked chats cannot be exported" => {
            crate::i18n::gettext(locale, "Locked chats cannot be exported").into_owned()
        }
        "Choose an export folder" => {
            crate::i18n::gettext(locale, "Choose an export folder").into_owned()
        }
        "This chat is no longer available for export" => {
            crate::i18n::gettext(locale, "This chat is no longer available for export").into_owned()
        }
        "An archived message could not be read" => {
            crate::i18n::gettext(locale, "An archived message could not be read").into_owned()
        }
        "An attachment could not be read; try exporting without attachments" => {
            crate::i18n::gettext(
                locale,
                "An attachment could not be read; try exporting without attachments",
            )
            .into_owned()
        }
        "An attachment is not a regular file" => {
            crate::i18n::gettext(locale, "An attachment is not a regular file").into_owned()
        }
        "Export cancelled" => crate::i18n::gettext(locale, "Export cancelled").into_owned(),
        written => written.to_owned(),
    }
}

#[derive(Default)]
pub(super) struct State {
    pub allowed: bool,
    job: Option<Job>,
}

struct Job {
    request: u64,
    chat: ChatId,
    cancelled: Arc<AtomicBool>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for State {
    fn drop(&mut self) {
        if let Some(job) = &self.job {
            job.cancelled.store(true, Ordering::Release);
        }
    }
}

impl Worker {
    /// Cancels the current job and bounds the wait for blocked storage to one second.
    /// A running blocking task retains its cancellation flag and temporary-file cleanup.
    pub(super) async fn stop_chat_export(&mut self) {
        if let Some(job) = self.chat_export.job.take() {
            job.cancelled.store(true, Ordering::Release);
            let result = if let Some(mut task) = job.task {
                match tokio::time::timeout(Duration::from_secs(1), &mut task).await {
                    Ok(Ok(())) => Ok(None),
                    Ok(Err(_)) => Err(crate::i18n::gettext(
                        self.locale,
                        "The export stopped unexpectedly",
                    )
                    .into_owned()),
                    Err(_) => {
                        // Queued blocking tasks can be aborted; running ones retain their
                        // cancellation flag and temporary-file cleanup until I/O returns.
                        task.abort();
                        Err(crate::i18n::gettext(
                            self.locale,
                            "Export cancellation is pending while storage finishes responding",
                        )
                        .into_owned())
                    }
                }
            } else {
                Ok(None)
            };
            self.emit(Event::ChatExportFinished {
                request: job.request,
                result,
            });
        }
    }

    /// Marks only the named chat's active export for cancellation without blocking the worker.
    pub(super) fn cancel_chat_export_for(&self, chat: &str) {
        if let Some(job) = &self.chat_export.job
            && job.chat == chat
        {
            job.cancelled.store(true, Ordering::Release);
        }
    }

    /// Checks account and chat permissions before starting an account-owned native save picker.
    pub(super) async fn begin_chat_export(
        &mut self,
        request: u64,
        chat: ChatId,
        include_media: bool,
    ) {
        self.stop_chat_export().await;
        let chat = self.canonical_str(&chat);
        if !self.chat_export.allowed
            || !self.privacy_ready
            || !self
                .archive
                .chat(&chat)
                .ok()
                .flatten()
                .is_some_and(|chat| !chat.locked)
        {
            self.emit(Event::ChatExportFinished {
                request,
                result: Err(crate::i18n::gettext(
                    self.locale,
                    "This chat is not available for export",
                )
                .into_owned()),
            });
            return;
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        self.chat_export.job = Some(Job {
            request,
            chat,
            cancelled,
            task: None,
        });
        let commands = self.commands.clone();
        let locale = self.locale;

        tokio::task::spawn_blocking(move || {
            let extension = if include_media { "zip" } else { "txt" };
            let target = crate::file_dialog::FileDialog::new()
                .set_title(crate::i18n::gettext(locale, "Export chat"))
                .set_file_name(format!("Chat export.{extension}"))
                .add_filter(
                    if include_media {
                        crate::i18n::gettext(locale, "Chat with attachments")
                    } else {
                        crate::i18n::gettext(locale, "Text file")
                    },
                    &[extension],
                )
                .save_file();
            let _ = commands.send(Command::ChatExportTarget {
                request,
                include_media,
                target,
            });
        });
    }

    /// Accepts only the current picker result, rechecks permissions and starts a read-only export.
    /// Cancellation clears the job before inspecting the destination or opening the archive.
    pub(super) fn chat_export_target(
        &mut self,
        request: u64,
        include_media: bool,
        target: Option<PathBuf>,
    ) {
        let Some(job) = self
            .chat_export
            .job
            .as_mut()
            .filter(|job| job.request == request)
        else {
            return;
        };
        if job.task.is_some() {
            return;
        }
        if job.cancelled.load(Ordering::Acquire) {
            self.chat_export.job = None;
            self.emit(Event::ChatExportFinished {
                request,
                result: Ok(None),
            });
            return;
        }
        let Some(target) = target else {
            self.chat_export.job = None;
            self.emit(Event::ChatExportFinished {
                request,
                result: Ok(None),
            });
            return;
        };
        if !self.chat_export.allowed || !self.privacy_ready {
            self.chat_export.job = None;
            self.emit(Event::ChatExportFinished {
                request,
                result: Err(crate::i18n::gettext(self.locale, "Export cancelled").into_owned()),
            });
            return;
        }
        let archive = self.dirs.archive_db();
        let roots = [self.dirs.state.clone(), self.dirs.cache.clone()];
        let commands = self.commands.clone();
        let chat = job.chat.clone();
        let cancelled = job.cancelled.clone();
        let locale = self.locale;
        job.task = Some(tokio::task::spawn_blocking(move || {
            let result = (|| -> anyhow::Result<_> {
                crate::archive::chat_export::check_cancelled(&cancelled)?;
                let parent = target
                    .parent()
                    .context(crate::i18n::gettext(locale, "Choose an export folder").into_owned())?
                    .canonicalize()?;
                for root in &roots {
                    let root = root.parent().and_then(Path::parent).unwrap_or(root);
                    if let Ok(root) = root.canonicalize() {
                        // Asked for outside the macro: xgettext's Rust reader
                        // finds no sentence inside a path-qualified one.
                        let inside = crate::i18n::gettext(
                            locale,
                            "Choose a folder outside ZapFast's application data",
                        );
                        anyhow::ensure!(!parent.starts_with(root), inside.into_owned());
                    }
                }
                crate::archive::chat_export::check_cancelled(&cancelled)?;
                let reader = Archive::export_reader(&archive)?;
                crate::archive::chat_export::check_cancelled(&cancelled)?;
                reader.export_chat(&chat, &target, include_media, &cancelled, |counts| {
                    let _ = commands.send(Command::ChatExportProgress { request, counts });
                })
            })();
            let result = if cancelled.load(Ordering::Acquire) {
                Ok(None)
            } else {
                result
                    .map(|counts| Some((target, counts)))
                    .map_err(|error| chat_export_failure(locale, &error.to_string()))
            };
            let _ = commands.send(Command::ChatExportFinished { request, result });
        }));
    }

    /// Forwards progress only while the originating request is still current.
    pub(super) fn chat_export_progress(&self, request: u64, counts: Counts) {
        if self
            .chat_export
            .job
            .as_ref()
            .is_some_and(|job| job.request == request)
        {
            self.emit(Event::ChatExportProgress { request, counts });
        }
    }

    /// Clears and reports only the current job, ignoring results from superseded requests.
    pub(super) fn chat_export_finished(
        &mut self,
        request: u64,
        result: Result<Option<(PathBuf, Counts)>, String>,
    ) {
        if self
            .chat_export
            .job
            .as_ref()
            .is_some_and(|job| job.request == request)
        {
            self.chat_export.job = None;
            self.emit(Event::ChatExportFinished { request, result });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::receipt_tests;
    use super::*;

    /// Every sentence the archive says of an export that is not written into
    /// the exported file is a refusal on its way to the window: each is said
    /// in the interface's language, asked for by its own literal.
    #[test]
    fn every_refusal_of_the_export_is_said_in_the_interface_language() {
        // A checkout may hold a file's lines ended with CRLF. Shipped code
        // only: a test's own words are no promises.
        let shipped = |source: &str| {
            let source = source.replace("\r\n", "\n");
            source[..source.find("\n#[cfg(test)]\nmod ").unwrap_or(source.len())].to_owned()
        };
        let (said, archive) = (
            shipped(include_str!("chat_export.rs")),
            shipped(include_str!("../../archive/chat_export.rs")),
        );
        // Written into the exported file, for whoever reads it, and the SQL
        // the archive is read with: no words of the interface's. Each as the
        // archive writes it, escapes and all, which is how they are read.
        const WRITTEN: [&str; 9] = [
            "ZapFast chat export: {}",
            "Times are UTC. Only locally saved messages are included.",
            r"No history or attachments were downloaded for this export.\n",
            "Document: {file_name}{}",
            "Sticker pack: {name}{}",
            r"Contact: {display_name}\n{vcard}",
            r"Poll: {question}\n{}",
            r"Location: {}\n{}\nhttps://maps.google.com/?q={latitude},{longitude}",
            "Live location (last saved position): https://maps.google.com/?q={latitude},{longitude}",
        ];
        let mut rest = archive.as_str();
        let mut seen = 0;
        while let Some(open) = rest.find('"') {
            let after = &rest[open + 1..];
            let bytes = after.as_bytes();
            let mut end = 0;
            while end < bytes.len() && bytes[end] != b'"' {
                end += if bytes[end] == b'\\' { 2 } else { 1 };
            }
            let literal = &after[..end.min(bytes.len())];
            rest = &after[(end + 1).min(bytes.len())..];
            if !literal.contains(' ') || !literal.starts_with(|c: char| c.is_uppercase()) {
                continue;
            }
            if WRITTEN.contains(&literal) || literal.starts_with("SELECT") {
                continue;
            }
            seen += 1;
            assert!(
                said.contains(&format!("\"{literal}\"")),
                "not said in the interface's language: {literal}"
            );
        }
        assert_eq!(seen, 9, "the archive's refusals: {seen}");
    }

    /// A cancelled picker result clears busy state without opening the archive or destination.
    #[test]
    fn a_cancelled_picker_result_finishes_without_opening_the_archive_or_target() {
        let (mut worker, events, _, _) = receipt_tests::worker();
        worker.chat_export.job = Some(Job {
            request: 7,
            chat: "fixture".into(),
            cancelled: Arc::new(AtomicBool::new(false)),
            task: None,
        });
        worker.cancel_chat_export_for("fixture");
        worker.chat_export_target(7, true, Some(PathBuf::from("not-opened.zip")));
        assert!(worker.chat_export.job.is_none());
        assert!(matches!(
            events.try_recv().unwrap(),
            Event::ChatExportFinished {
                request: 7,
                result: Ok(None)
            }
        ));
        worker.chat_export_target(7, true, None);
        assert!(events.try_recv().is_err(), "a late duplicate stays stale");
    }

    /// Archive setup errors return through the blocking task instead of the account worker.
    #[tokio::test]
    async fn unavailable_export_archive_reports_through_the_background_task() {
        let (mut worker, events, mut commands, _) = receipt_tests::worker();
        let directory = tempfile::tempdir().unwrap();
        worker.dirs =
            crate::paths::AppDirs::under(&directory.path().join("app")).account(&worker.dirs.id);
        worker.chat_export.allowed = true;
        worker.chat_export.job = Some(Job {
            request: 9,
            chat: "fixture".into(),
            cancelled: Arc::new(AtomicBool::new(false)),
            task: None,
        });
        let target = directory.path().join("export.txt");
        worker.chat_export_target(9, false, Some(target.clone()));
        assert!(worker.chat_export.job.as_ref().unwrap().task.is_some());
        assert!(events.try_recv().is_err());
        let command = tokio::time::timeout(Duration::from_secs(3), commands.recv())
            .await
            .unwrap()
            .unwrap();
        let Command::ChatExportFinished { request, result } = command else {
            panic!("expected the background export result");
        };
        assert_eq!(request, 9);
        assert_eq!(result.as_ref().unwrap_err(), "The archive is unavailable");
        worker.chat_export_finished(request, result);
        assert!(worker.chat_export.job.is_none());
        assert!(matches!(
            events.try_recv().unwrap(),
            Event::ChatExportFinished {
                request: 9,
                result: Err(_)
            }
        ));
        assert!(!worker.dirs.archive_db().exists());
        assert!(!target.exists());
    }

    /// A stalled blocking writer cannot make cancellation wait indefinitely.
    #[tokio::test]
    async fn cancellation_does_not_wait_forever_for_blocking_storage() {
        let (mut worker, events, _, _) = receipt_tests::worker();
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        let (release, blocked) = std::sync::mpsc::channel();
        struct Release(std::sync::mpsc::Sender<()>);
        impl Drop for Release {
            fn drop(&mut self) {
                let _ = self.0.send(());
            }
        }
        let release = Release(release);
        let (started, ready) = tokio::sync::oneshot::channel();
        let (finished, done) = tokio::sync::oneshot::channel();
        let task = tokio::task::spawn_blocking(move || {
            let _ = started.send(());
            let _ = blocked.recv();
            let _ = finished.send(flag.load(Ordering::Acquire));
        });
        ready.await.unwrap();
        worker.chat_export.job = Some(Job {
            request: 8,
            chat: "fixture".into(),
            cancelled: cancelled.clone(),
            task: Some(task),
        });
        tokio::time::timeout(Duration::from_secs(3), worker.stop_chat_export())
            .await
            .unwrap();
        assert!(cancelled.load(Ordering::Acquire));
        assert!(worker.chat_export.job.is_none());
        assert!(matches!(
            events.try_recv().unwrap(),
            Event::ChatExportFinished {
                request: 8,
                result: Err(_)
            }
        ));
        drop(release);
        assert!(
            tokio::time::timeout(Duration::from_secs(3), done)
                .await
                .unwrap()
                .unwrap()
        );
    }

    /// Denied exports never open a picker; stale results cannot replace a newer job.
    #[tokio::test]
    async fn withheld_exports_never_open_a_picker_and_stale_callbacks_leave_new_work_alone() {
        let (mut worker, events, _, _) = receipt_tests::worker();
        worker.begin_chat_export(1, "fixture".into(), true).await;
        assert!(worker.chat_export.job.is_none());
        assert!(matches!(
            events.try_recv().unwrap(),
            Event::ChatExportFinished {
                request: 1,
                result: Err(_)
            }
        ));
        let cancelled = Arc::new(AtomicBool::new(false));
        worker.chat_export.job = Some(Job {
            request: 3,
            chat: "fixture".into(),
            cancelled: cancelled.clone(),
            task: None,
        });
        worker.chat_export_finished(2, Ok(None));
        worker.chat_export_progress(2, Counts::default());
        assert_eq!(worker.chat_export.job.as_ref().unwrap().request, 3);
        assert!(events.try_recv().is_err());
        worker.cancel_chat_export_for("other");
        assert!(!cancelled.load(Ordering::Acquire));
        worker.stop_chat_export().await;
        assert!(cancelled.load(Ordering::Acquire));
        assert!(worker.chat_export.job.is_none());
    }
}

//! How long the worker takes to file a catch-up, the backlog WhatsApp sends
//! after a long time offline. The library hands it over in batches of up to
//! 200, all queued at once, and the window shows "Connecting…" until the
//! worker reaches the `Connected` event behind them.
//!
//! Ignored, so it never runs with the suite. Run it alone:
//!
//! ```sh
//! cargo test --release --lib catch_up_bench -- --ignored --nocapture
//! ```
//!
//! `ZAPFAST_BENCH_MESSAGES` and `ZAPFAST_BENCH_CHATS` change the size, and
//! `ZAPFAST_BENCH_ARCHIVED` files that many older messages first, untimed,
//! as a long-used archive holds; with `ZAPFAST_BENCH_READ=1` they are read
//! before the catch-up starts. All the data is synthetic: made-up ids, names
//! and text.

use super::*;

fn setting(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

/// The `n`th message of the backlog: chats take turns, a third of them
/// groups, with a photo now and then and some replies.
fn backlog_message(prefix: &str, n: usize, chats: usize, at: i64) -> wa_events::InboundMessage {
    let index = n % chats;
    let group = index.is_multiple_of(3);
    let chat = if group {
        format!("1203630000{index:05}@g.us")
    } else {
        format!("1202555{index:05}@s.whatsapp.net")
    };
    let sender = if group {
        format!("1202666{:05}@s.whatsapp.net", n % 11)
    } else {
        chat.clone()
    };
    let mut message = wa::Message::default();
    match n % 20 {
        0 => {
            message.image_message = MessageField::some({
                let mut image = wa::message::ImageMessage::default();
                image.url = Some(format!("https://mmg.example.invalid/{n}"));
                image.direct_path = Some(format!("/v/t62/{n}"));
                image.mimetype = Some("image/jpeg".into());
                image.media_key = Some(vec![7; 32]);
                image.file_sha256 = Some(vec![8; 32]);
                image.file_enc_sha256 = Some(vec![9; 32]);
                image.file_length = Some(180_000);
                image.jpeg_thumbnail = Some(vec![1; 6_000]);
                image
            });
        }
        1..=3 => {
            message.extended_text_message = MessageField::some({
                let mut text = wa::message::ExtendedTextMessage::default();
                text.text = Some(format!("a reply number {n} with a few more words in it"));
                text.context_info = MessageField::some({
                    let mut context = wa::ContextInfo::default();
                    context.stanza_id = Some(format!("{prefix}{}", n.saturating_sub(chats)));
                    context.participant = Some(sender.clone());
                    context.quoted_message = MessageField::some({
                        let mut quoted = wa::Message::default();
                        quoted.conversation = Some("the message replied to".into());
                        quoted
                    });
                    context
                });
                text
            });
        }
        _ => {
            message.conversation = Some(format!(
                "synthetic message {n}: a line of ordinary chat text of ordinary length"
            ));
        }
    }
    wa_events::InboundMessage::builder()
        .message(Arc::new(message))
        .info(Arc::new(MessageInfo {
            id: format!("{prefix}{n}").as_str().into(),
            source: MessageSource {
                chat: chat.parse().unwrap(),
                sender: sender.parse().unwrap(),
                is_group: group,
                ..Default::default()
            },
            timestamp: whatsapp_rust::wacore::time::from_secs(at + n as i64).unwrap(),
            push_name: format!("Person {}", n % 97).as_str().into(),
            is_offline: true,
            ..Default::default()
        }))
        .build()
}

#[test]
#[ignore = "a benchmark: run alone with --ignored --nocapture"]
fn catch_up_bench() {
    let messages = setting("ZAPFAST_BENCH_MESSAGES", 15_000);
    let chats = setting("ZAPFAST_BENCH_CHATS", 60);
    let archived = setting("ZAPFAST_BENCH_ARCHIVED", 0);
    let read = setting("ZAPFAST_BENCH_READ", 0) == 1;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("archive.db");
    let (mut worker, events, _commands, _wa) = super::receipt_tests::worker();
    worker.archive = Archive::open_encrypted_for_test(&path, &[7; 32]).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    // What a long-used archive already holds, filed the same way, untimed.
    let (sender, mut waiting) = mpsc::unbounded_channel();
    let older: Vec<_> = (0..archived)
        .map(|n| backlog_message("H", n, chats, 1_700_000_000))
        .collect();
    for chunk in older.chunks(200) {
        let event = wa_events::Event::Messages(
            wa_events::MessageBatch::builder()
                .messages(chunk.to_vec().into())
                .origin(wa_events::BatchOrigin::OfflineDrain)
                .build(),
        );
        let _ = sender.send(RuntimeEvent::WhatsApp {
            session: worker.account_session,
            event: Arc::new(event),
        });
    }
    drop(sender);
    runtime.block_on(async {
        while let Some(event) = waiting.recv().await {
            worker.runtime_events(event, &mut waiting).await;
            while events.try_recv().is_ok() {}
        }
    });
    if read {
        for chat in worker.archive.chats().unwrap() {
            worker.archive.set_unread(&chat.id, 0).unwrap();
        }
    }
    let (sender, mut waiting) = mpsc::unbounded_channel();
    let batch: Vec<_> = (0..messages)
        .map(|n| backlog_message("B", n, chats, 1_760_000_000))
        .collect();
    for chunk in batch.chunks(200) {
        let event = wa_events::Event::Messages(
            wa_events::MessageBatch::builder()
                .messages(chunk.to_vec().into())
                .origin(wa_events::BatchOrigin::OfflineDrain)
                .build(),
        );
        let _ = sender.send(RuntimeEvent::WhatsApp {
            session: worker.account_session,
            event: Arc::new(event),
        });
    }
    drop(sender);
    let mut ui_events = 0usize;
    let mut slowest = (Duration::ZERO, 0usize);
    let mut filed = 0usize;
    let started = Instant::now();
    runtime.block_on(async {
        while let Some(event) = waiting.recv().await {
            let round = Instant::now();
            worker.runtime_events(event, &mut waiting).await;
            let took = round.elapsed();
            filed += 1;
            if took > slowest.0 {
                slowest = (took, filed);
            }
            while events.try_recv().is_ok() {
                ui_events += 1;
            }
        }
    });
    let seconds = started.elapsed().as_secs_f64();
    let stored = worker
        .archive
        .count_messages_for_test()
        .expect("count the messages") as usize
        - archived;
    println!(
        "catch-up: {messages} messages in {chats} chats ({archived} already archived{}) filed in {seconds:.2} s ({:.0} a second, {:.2} ms each); {stored} stored; {ui_events} window events; slowest round {:.0} ms",
        if read { ", read" } else { ", unread" },
        messages as f64 / seconds,
        seconds * 1000.0 / messages as f64,
        slowest.0.as_secs_f64() * 1000.0,
    );
}

#[tokio::test]
async fn a_failed_archive_leaves_later_deliveries_queued() {
    // Dropped after the worker, whose archive is open in it.
    let directory = tempfile::tempdir().unwrap();
    let (mut worker, _events, _commands, _wa) = receipt_tests::worker();
    let (_, _, failed) = crate::archive::tests::failed_connection(directory.path());
    worker.archive = failed;
    let (sender, mut waiting) = mpsc::unbounded_channel();
    for n in [4, 5] {
        let batch = wa_events::MessageBatch::builder()
            .messages(vec![backlog_message("B", n, 6, 1_760_000_000)].into())
            .origin(wa_events::BatchOrigin::OfflineDrain)
            .build();
        sender
            .send(RuntimeEvent::WhatsApp {
                session: worker.account_session,
                event: Arc::new(wa_events::Event::Messages(batch)),
            })
            .unwrap();
    }
    let first = waiting.recv().await.unwrap();
    worker.runtime_events(first, &mut waiting).await;
    assert_eq!(waiting.len(), 1, "the later one waits for the archive");
}

/// WhatsApp has marked them as delivered: they come only once.
#[tokio::test]
async fn messages_lost_with_a_failed_batch_are_filed_by_the_next_connection() {
    let directory = tempfile::tempdir().unwrap();
    let (mut worker, _events, _commands, _wa) = receipt_tests::worker();
    worker.dirs = crate::paths::AppDirs::under(directory.path()).as_account();
    let state = worker.dirs.archive_db();
    std::fs::create_dir_all(state.parent().unwrap()).unwrap();
    let (_, key, failed) = crate::archive::tests::failed_connection(state.parent().unwrap());
    worker.archive = failed;
    let (sender, mut waiting) = mpsc::unbounded_channel();
    for n in [4, 5] {
        let batch = wa_events::MessageBatch::builder()
            .messages(vec![backlog_message("B", n, 6, 1_760_000_000)].into())
            .origin(wa_events::BatchOrigin::OfflineDrain)
            .build();
        sender
            .send(RuntimeEvent::WhatsApp {
                session: worker.account_session,
                event: Arc::new(wa_events::Event::Messages(batch)),
            })
            .unwrap();
    }
    let first = waiting.recv().await.unwrap();
    worker.runtime_events(first, &mut waiting).await;
    assert!(
        worker
            .check_archive(move |path| Archive::open_encrypted_for_test(path, &key))
            .await
    );
    let second = waiting.recv().await.unwrap();
    worker.runtime_events(second, &mut waiting).await;
    assert_eq!(worker.archive.count_messages_for_test().unwrap(), 62);
    assert!(worker.unstored.is_empty());
}

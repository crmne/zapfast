//! What a long-used archive costs the worker wherever it has to find the
//! messages that hold a downloaded file: at every launch, before it connects
//! (`relocate_media`), when a photo is deleted for everyone, and when a chat
//! with a starred message is cleared.
//!
//! Ignored, so it never runs with the suite. Run it alone:
//!
//! ```sh
//! cargo test --config 'profile.dev.opt-level=3' --locked --lib attachment_bench -- --ignored --nocapture
//! ```
//!
//! It uses only what the worker had before the archive's index of files, so
//! copy this file onto an older commit (and add `mod attachment_bench;`) for
//! the figures before. `ZAPFAST_BENCH_MESSAGES` and `ZAPFAST_BENCH_CHATS`
//! change the size, and `ZAPFAST_BENCH_PHOTO_EVERY` how many messages there
//! are to each downloaded photo. All the data is synthetic: made-up ids and
//! text, and empty files.

use super::*;

const RUNS: usize = 9;

fn setting(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

fn timed(work: impl FnOnce()) -> f64 {
    let started = Instant::now();
    work();
    started.elapsed().as_secs_f64() * 1000.0
}

fn report(what: &str, mut ms: Vec<f64>) {
    ms.sort_by(f64::total_cmp);
    println!(
        "{what}\tmedian_ms={:.2}\tmin_ms={:.2}\tmax_ms={:.2}",
        ms[ms.len() / 2],
        ms[0],
        ms[ms.len() - 1]
    );
}

#[test]
#[ignore = "a benchmark: run alone with --ignored --nocapture"]
fn attachment_bench() {
    let messages = setting("ZAPFAST_BENCH_MESSAGES", 200_000);
    let chats = setting("ZAPFAST_BENCH_CHATS", 501);
    let photo_every = setting("ZAPFAST_BENCH_PHOTO_EVERY", 20);
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("archive.db");
    let open = || Archive::open_encrypted_for_test(&path, &[7; 32]).unwrap();
    let chat = |n: usize| format!("1202555{:05}@s.whatsapp.net", n % chats);
    let (mut worker, _events, _commands, _wa) = super::receipt_tests::worker();
    worker.dirs = crate::paths::AppDirs::under(directory.path()).as_account();
    worker.archive = open();
    let cache = worker.dirs.media_cache_dir();
    std::fs::create_dir_all(&cache).unwrap();

    for n in 0..chats {
        worker.archive.ensure_chat(&chat(n), "Ada").unwrap();
    }
    let rows: Vec<Message> = (0..messages)
        .map(|n| {
            let mut row =
                crate::archive::tests::message(&chat(n), &format!("M{n}"), n as i64, true);
            row.content = Content::text(format!(
                "synthetic message {n}: a line of ordinary chat text of ordinary length"
            ));
            if n.is_multiple_of(photo_every) {
                let file = cache.join(format!("M{n}.jpg"));
                std::fs::write(&file, []).unwrap();
                row.thumbnail = Some(vec![1; 6_000]);
                row.content = Content::Image {
                    motion: None,
                    caption: None,
                    media: Media {
                        mime: "image/jpeg".into(),
                        size: 180_000,
                        width: Some(1200),
                        height: Some(900),
                        album: None,
                        path: Some(file),
                        state: Default::default(),
                    },
                };
            }
            row
        })
        .collect();
    let filing = timed(|| {
        worker.archive.begin_batch().unwrap();
        for row in &rows {
            worker.archive.insert_message(row, Some(&[5; 200])).unwrap();
        }
        worker.archive.end_batch().unwrap();
    });
    println!("FILE\tmessages={messages}\tms={filing:.0}");

    // An archive from before the index builds it on its first open. Without
    // the index in the code, these are two ordinary opens.
    worker
        .archive
        .execute_for_tests("DROP INDEX IF EXISTS messages_with_files");
    report("FIRST-OPEN", vec![timed(|| worker.archive = open())]);
    report(
        "OPEN",
        (0..RUNS)
            .map(|_| timed(|| worker.archive = open()))
            .collect(),
    );

    // A launch starts with an empty page cache, so each run opens the archive
    // again.
    report(
        "LAUNCH",
        (0..RUNS)
            .map(|_| {
                worker.archive = open();
                timed(|| worker.relocate_media())
            })
            .collect(),
    );

    report(
        "DELETE-PHOTO",
        (0..RUNS)
            .map(|run| {
                let n = run * photo_every;
                let file = cache.join(format!("M{n}.jpg"));
                let ms = timed(|| assert!(worker.revoke_here(&chat(n), &format!("M{n}"))));
                assert!(!file.exists(), "only this message used the file");
                ms
            })
            .collect(),
    );

    // The star keeps one message, so the files the chat shares with others
    // are looked for.
    report(
        "CLEAR-CHAT",
        (0..RUNS)
            .map(|run| {
                let chat = chat(run);
                worker.archive.star(&chat, &format!("M{run}"), 1).unwrap();
                timed(|| assert!(worker.empty_chat(&chat, i64::MAX, true, false)))
            })
            .collect(),
    );
    println!("SIZE\tbytes={}", std::fs::metadata(&path).unwrap().len());
}

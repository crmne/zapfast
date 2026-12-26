//! An ignored benchmark of the info panel's lists: what reading them and filing
//! a chat cost.
//!
//! ```sh
//! cargo test --config 'profile.dev.opt-level=3' --locked --lib read_bench -- --ignored --nocapture
//! ```
//!
//! It uses only what `Archive` had before the panel's index, so copy this file
//! onto an older commit (and add `mod read_bench;`) for the figures before.
//! `ZAPFAST_BENCH_KEEP=<file>` keeps the archive it wrote, and
//! `ZAPFAST_BENCH_OPEN=<file>` times the first open of such an archive.
//! `ZAPFAST_BENCH_MESSAGES` changes the chat's length. All the data is
//! synthetic: made-up ids and text.

use std::time::Instant;

use super::*;

pub(super) const CHAT: &str = "12025550100@s.whatsapp.net";
const KEY: [u8; 32] = [7; 32];

/// A long chat as people write them: mostly text, a photo in every twenty
/// messages, a link in every fifty and a document in every thousand.
pub(super) fn content(n: usize) -> Content {
    let media = Media {
        mime: "image/jpeg".into(),
        size: 180_000,
        width: Some(1200),
        height: Some(900),
        album: None,
        path: None,
        state: Default::default(),
    };
    if n.is_multiple_of(1000) {
        Content::Document {
            media,
            file_name: format!("Notes {n}.pdf"),
            caption: None,
            pages: Some(2),
        }
    } else if n.is_multiple_of(20) {
        Content::Image {
            motion: None,
            caption: None,
            media,
        }
    } else if n.is_multiple_of(50) || n % 50 == 1 {
        Content::text(format!("see https://example.invalid/{n} when you can"))
    } else {
        Content::text(format!(
            "synthetic message {n}: a line of ordinary chat text of ordinary length"
        ))
    }
}

#[test]
#[ignore = "a benchmark: run alone with --ignored --nocapture"]
fn read_bench() {
    let messages = std::env::var("ZAPFAST_BENCH_MESSAGES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(50_000);
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("archive.db");
    let size = |path: &Path| std::fs::metadata(path).unwrap().len();

    if let Some(older) = std::env::var_os("ZAPFAST_BENCH_OPEN") {
        std::fs::copy(older, &path).unwrap();
        let before = size(&path);
        let start = Instant::now();
        drop(Archive::open_encrypted_for_test(&path, &KEY).unwrap());
        println!(
            "UPGRADE\tfirst_open_ms={:.1}\tbytes_before={before}\tbytes={}",
            start.elapsed().as_secs_f64() * 1000.0,
            size(&path)
        );
        return;
    }

    let archive = Archive::open_encrypted_for_test(&path, &KEY).unwrap();
    archive.ensure_chat(CHAT, "Ada").unwrap();
    let start = Instant::now();
    archive.begin_batch().unwrap();
    for n in 1..=messages {
        let mut row = super::tests::message(CHAT, &format!("M{n}"), n as i64, n % 3 == 0);
        row.content = content(n);
        if matches!(row.content, Content::Image { .. }) {
            row.thumbnail = Some(vec![1; 6_000]);
        }
        archive.insert_message(&row, Some(&[5; 200])).unwrap();
    }
    archive.end_batch().unwrap();
    let seconds = start.elapsed().as_secs_f64();

    let limit = crate::model::MEDIA_LIST_LIMIT + 1;
    let mut listed = 0;
    let mut taken: Vec<f64> = (0..15)
        .map(|_| {
            let start = Instant::now();
            listed = archive.media_docs_links(CHAT, limit).unwrap().len();
            start.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    taken.sort_by(f64::total_cmp);
    drop(archive);
    println!(
        "WRITE\tmessages={messages}\tseconds={seconds:.2}\tbytes={}",
        size(&path)
    );
    println!("PANEL\tms={:.2}\tlisted={listed}", taken[7]);
    if let Some(keep) = std::env::var_os("ZAPFAST_BENCH_KEEP") {
        std::fs::copy(&path, keep).unwrap();
    }
}

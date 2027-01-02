//! Times a large synthetic archive: open, open a long chat, search and quit.
//!
//! ```sh
//! cargo test --release --lib open_bench -- --ignored --nocapture
//! ```
//!
//! `ZAPFAST_BENCH_DB=<file>` keeps the built archive and times a copy of it,
//! so two builds can be timed on the same file. It holds synthetic data only.

use std::path::Path;
use std::time::Instant;

use rusqlite::params;

use super::tests::message;
use super::{Archive, CHAT_COLUMNS, CHAT_JOIN, SEARCH_COLUMNS, SEARCHED_TEXT};
use crate::model::Content;

const KEY: [u8; 32] = [7; 32];
const LONG_CHAT: &str = "100@s.whatsapp.net";

fn setting(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

/// One chat of `long` messages, and the rest of `total` spread over 500 others.
fn build(path: &Path, total: usize, long: usize) {
    let archive = Archive::open_encrypted_for_test(path, &KEY).unwrap();
    let chats: Vec<String> = (0..500)
        .map(|index| format!("{}@s.whatsapp.net", 1000 + index))
        .collect();
    archive.begin_batch().unwrap();
    archive.ensure_chat(LONG_CHAT, "Long").unwrap();
    for chat in &chats {
        archive.ensure_chat(chat, "Short").unwrap();
    }
    let raw = [0x5a; 300];
    for index in 0..total {
        let chat = if index % (total / long) == 0 {
            LONG_CHAT
        } else {
            &chats[index % chats.len()]
        };
        let mut row = message(
            chat,
            &format!("BENCH{index:08}"),
            1_700_000_000 + index as i64,
            index % 3 == 0,
        );
        let rare = if index % 9973 == 0 { " zebra" } else { "" };
        row.content = Content::text(format!(
            "synthetic line {index} about lunch, trains and the weather{rare}"
        ));
        archive.insert_message(&row, Some(&raw)).unwrap();
    }
    archive.end_batch().unwrap();
    // Start every run with no planner statistics and an empty WAL.
    drop(archive);
    let archive = super::encryption::open(path, &KEY).unwrap();
    archive
        .execute_batch("DROP TABLE IF EXISTS sqlite_stat1; PRAGMA wal_checkpoint(TRUNCATE);")
        .unwrap();
}

fn milliseconds(work: impl FnOnce()) -> f64 {
    let started = Instant::now();
    work();
    started.elapsed().as_secs_f64() * 1000.0
}

fn bytes(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |file| file.len())
}

fn session(path: &Path, label: &str) {
    let mut opened = None;
    let open = milliseconds(|| {
        let archive = Archive::open_encrypted_for_test(path, &KEY).unwrap();
        assert!(!archive.chats().unwrap().is_empty());
        opened = Some(archive);
    });
    let archive = opened.unwrap();
    // For measuring one pragma on its own, on either build.
    if let Ok(pragma) = std::env::var("ZAPFAST_BENCH_PRAGMA") {
        archive.connection.execute_batch(&pragma).unwrap();
    }
    let long_chat = milliseconds(|| {
        assert_eq!(archive.messages(LONG_CHAT, None, 61).unwrap().len(), 61);
    });
    let scroll = milliseconds(|| {
        let mut before: Option<(i64, String)> = None;
        for _ in 0..50 {
            let page = archive
                .messages(
                    LONG_CHAT,
                    before.as_ref().map(|(time, id)| (*time, id.as_str())),
                    61,
                )
                .unwrap();
            before = page.first().map(|row| (row.timestamp, row.id.clone()));
        }
    });
    let search = milliseconds(|| {
        assert!(!archive.search_messages("zebra", 50).unwrap().is_empty());
    });
    let chat_search = milliseconds(|| {
        let found = archive.search_chat_messages(LONG_CHAT, "weather", None, None, 81);
        assert_eq!(found.unwrap().len(), 81);
    });
    let chats = milliseconds(|| {
        for _ in 0..5 {
            assert!(!archive.chats().unwrap().is_empty());
        }
    });
    let wal = bytes(&path.with_extension("db-wal"));
    let quit = milliseconds(|| drop(archive));
    println!("SIZE {label} wal_before_quit {wal} file {}", bytes(path));
    println!(
        "BENCH {label} open {open:.2} long_chat {long_chat:.2} scroll50 {scroll:.2} \
         search {search:.2} chat_search {chat_search:.2} chats5 {chats:.2} quit {quit:.2}"
    );
}

fn plans(path: &Path, label: &str) {
    let archive = Archive::open_encrypted_for_test(path, &KEY).unwrap();
    let queries = [
        (
            "chats",
            format!("SELECT {CHAT_COLUMNS} {CHAT_JOIN} ORDER BY c.last_activity DESC"),
        ),
        (
            "long_chat",
            "SELECT id, content FROM messages
             WHERE chat = ?1 AND (timestamp < ?2 OR (timestamp = ?2 AND (COALESCE(history_order, 9223372036854775807), rowid) <
                 (SELECT COALESCE(history_order, 9223372036854775807), rowid
                  FROM messages WHERE chat = ?1 AND id = ?3)))
             ORDER BY timestamp DESC, COALESCE(history_order, 9223372036854775807) DESC, rowid DESC
             LIMIT ?4"
                .to_owned(),
        ),
        (
            "search",
            format!(
                "SELECT {SEARCH_COLUMNS} FROM messages
                 WHERE json_valid(content) AND {SEARCHED_TEXT} LIKE ?1 ESCAPE '\\'
                 ORDER BY timestamp DESC, COALESCE(history_order, 9223372036854775807) DESC, rowid DESC
                 LIMIT ?2"
            ),
        ),
        (
            "chat_search",
            format!(
                "SELECT {SEARCH_COLUMNS} FROM messages
                 WHERE chat = ?1 AND timestamp >= ?2 AND timestamp < ?3
                 AND json_valid(content)
                 AND json_extract(content, '$.kind') != 'disappearing_timer'
                 AND (?4 IS NULL OR {SEARCHED_TEXT} LIKE ?4 ESCAPE '\\')
                 ORDER BY timestamp DESC, COALESCE(history_order, 9223372036854775807) DESC, rowid DESC
                 LIMIT ?5"
            ),
        ),
    ];
    for (name, sql) in queries {
        let mut statement = archive
            .connection
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap();
        let count = statement.parameter_count();
        let steps: Vec<String> = statement
            .query_map(
                rusqlite::params_from_iter(std::iter::repeat_n(1, count)),
                |row| row.get(3),
            )
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        println!("PLAN {label} {name}: {}", steps.join(" | "));
    }
    let statistics: i64 = archive
        .connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name = ?1",
            params!["sqlite_stat1"],
            |row| row.get(0),
        )
        .unwrap();
    println!("PLAN {label} sqlite_stat1 tables: {statistics}");
}

#[test]
#[ignore = "a benchmark: run alone with --ignored --nocapture"]
fn open_bench() {
    let total = setting("ZAPFAST_BENCH_MESSAGES", 200_000);
    let long = setting("ZAPFAST_BENCH_LONG", 50_000);
    let directory = tempfile::tempdir().unwrap();
    let built = std::env::var_os("ZAPFAST_BENCH_DB")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| directory.path().join("built.db"));
    if !built.exists() {
        build(&built, total, long);
    }
    let path = directory.path().join("archive.db");
    std::fs::copy(&built, &path).unwrap();
    // The second session shows whether the first left anything behind.
    session(&path, "first");
    session(&path, "second");
    plans(&path, "after");
    // Full statistics, to show whether `PRAGMA optimize` could change a plan.
    let fresh = directory.path().join("fresh.db");
    std::fs::copy(&built, &fresh).unwrap();
    let raw = super::encryption::open(&fresh, &KEY).unwrap();
    raw.execute_batch("PRAGMA analysis_limit = 0; ANALYZE;")
        .unwrap();
    drop(raw);
    plans(&fresh, "full_analyze");
}

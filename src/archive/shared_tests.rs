//! The test that the info panel's index lists what reading every row did. All
//! the data is synthetic.

use super::read_bench::{CHAT, content};
use super::*;

/// What `Archive::media_docs_links` read before it had an index: every row of
/// the chat, once for each list.
fn scan_every_row(archive: &Archive, chat: &str, limit: usize) -> Vec<Message> {
    let read = |columns: &str, filter: &str| -> Vec<Message> {
        archive
            .connection
            .prepare(&format!(
                "SELECT {columns} FROM messages
                 WHERE chat = ?1 AND json_valid(content) AND {filter}
                 ORDER BY timestamp DESC, rowid DESC"
            ))
            .unwrap()
            .query_map(params![chat], searched_message)
            .unwrap()
            .map(Result::unwrap)
            .filter(|row| {
                !matches!(row.content, Content::Text { .. }) || !row.content.web_links().is_empty()
            })
            .take(limit)
            .collect()
    };
    let kind = "json_extract(content, '$.kind')";
    let text = "json_extract(content, '$.text')";
    let mut rows = read(SEARCH_COLUMNS, &format!("{kind} IN ('image', 'video')"));
    rows.extend(read(SEARCH_COLUMNS, &format!("{kind} = 'document'")));
    rows.extend(read(
        BARE_COLUMNS,
        &format!(
            "{kind} = 'text' AND (json_extract(content, '$.preview') IS NOT NULL
             OR {text} LIKE '%http://%' OR {text} LIKE '%https://%' OR {text} LIKE '%www.%')"
        ),
    ));
    rows.sort_by_key(|row| std::cmp::Reverse(row.timestamp));
    rows
}

/// The index follows inserts, edits, deletions and shared timestamps, on an
/// archive that was filled before the index existed.
#[test]
fn the_info_panel_lists_what_reading_every_row_did() {
    let archive = Archive::in_memory().unwrap();
    archive.execute_for_tests("DROP INDEX messages_shared");
    let other = "12025550101@s.whatsapp.net";
    for chat in [CHAT, other] {
        archive.ensure_chat(chat, "Ada").unwrap();
    }
    let insert = |n: usize| {
        let chat = if n.is_multiple_of(7) { other } else { CHAT };
        // Four messages share each second, so ties are ordered too.
        let mut row = super::tests::message(chat, &format!("M{n}"), (n / 4) as i64, false);
        row.content = match n % 9 {
            0 => Content::text("HTTPS://Example.invalid/loud"),
            1 => Content::text("type http:// first"),
            2 => Content::text("www.example.invalid"),
            3 => Content::Video {
                caption: None,
                media: Media {
                    mime: "video/mp4".into(),
                    size: 900_000,
                    width: Some(640),
                    height: Some(480),
                    album: None,
                    path: None,
                    state: Default::default(),
                },
                seconds: Some(4),
                gif: false,
                note: false,
            },
            // One of the benchmark's rare documents.
            4 => content(1000),
            _ => content(n),
        };
        row.thumbnail = Some(vec![1, 2, 3]);
        archive.insert_message(&row, None).unwrap();
    };
    (1..=2_000).for_each(insert);
    create_shared_index(&archive.connection).unwrap();
    (2_001..=3_000).for_each(insert);
    let link = serde_json::to_string(&Content::text("now https://example.invalid/e")).unwrap();
    let plain = serde_json::to_string(&Content::text("no longer one")).unwrap();
    for (rule, content) in [("rowid % 31 = 0", link), ("rowid % 37 = 0", plain)] {
        archive
            .connection
            .execute(
                &format!("UPDATE messages SET content = ?1 WHERE {rule}"),
                params![content],
            )
            .unwrap();
    }
    archive.execute_for_tests("DELETE FROM messages WHERE rowid % 41 = 0");

    for chat in [CHAT, other] {
        for limit in [1, 10, 10_000] {
            let expected = scan_every_row(&archive, chat, limit);
            assert!(expected.len() >= limit.min(100), "the sample is not empty");
            assert_eq!(
                format!("{:?}", archive.media_docs_links(chat, limit).unwrap()),
                format!("{expected:?}"),
                "{chat} at {limit}"
            );
        }
    }
}

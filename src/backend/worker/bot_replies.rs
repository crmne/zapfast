//! Meta AI messages.
//!
//! A message that invokes Meta AI arrives wrapped in `bot_invoke_message`, and
//! Meta AI answers with a `rich_response_message`: a list of parts, each text,
//! code, a table, a formula, an image, or a map. The parts that are text at
//! heart become one text message, code in a WhatsApp monospace block; a reply
//! with none of them shows as an unsupported message rather than vanishing.

use super::*;
use whatsapp_rust::waproto::whatsapp::AIRichResponseMessage;
use whatsapp_rust::waproto::whatsapp::AIRichResponseSubMessage;

/// What an unreadable reply is called in its placeholder.
const UNREADABLE: &str = "Meta AI reply";

/// The message inside a Meta AI invocation, unwrapped like the library's own
/// wrappers.
pub(super) fn invoked(base: &wa::Message) -> Option<&wa::Message> {
    base.bot_invoke_message
        .as_option()
        .and_then(|wrapper| wrapper.message.as_option())
        .map(|inner| inner.get_base_message())
}

/// A rich response as the text it reads as.
pub(super) fn content(reply: &AIRichResponseMessage) -> Content {
    let mut parts: Vec<String> = reply.submessages.iter().filter_map(part).collect();
    if parts.is_empty()
        && let Some(data) = reply
            .unified_response
            .as_option()
            .and_then(|u| u.data.as_deref())
    {
        parts = unified_response_parts(data);
    }
    if parts.is_empty()
        && let Some(data) = reply
            .original_recipient_metadata
            .as_option()
            .and_then(|u| u.data.as_deref())
    {
        parts = unified_response_parts(data);
    }
    if parts.is_empty() {
        log_unreadable_reply(reply);
        return Content::Unsupported {
            what: UNREADABLE.to_owned(),
        };
    }
    Content::Text {
        text: parts.join("\n\n"),
        preview: None,
    }
}

fn unified_response_parts(data: &[u8]) -> Vec<String> {
    let Some(value) = decode_unified_json(data) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    extract_unified_json(&value, &mut out);
    out
}

fn decode_unified_json(data: &[u8]) -> Option<serde_json::Value> {
    if let Ok(value) = serde_json::from_slice::<serde_json::Value>(data) {
        return Some(value);
    }
    let text = std::str::from_utf8(data).ok()?.trim();
    use base64::Engine as _;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(text)
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(text))
        .ok()?;
    serde_json::from_slice::<serde_json::Value>(&decoded).ok()
}

fn push_unique_piece(out: &mut Vec<String>, text: &str) {
    let trimmed = text.trim_end();
    if trimmed.trim().is_empty() {
        return;
    }
    if out.last().is_some_and(|prev| prev == trimmed) {
        return;
    }
    out.push(trimmed.to_owned());
}

fn is_bare_url(s: &str) -> bool {
    let t = s.trim();
    (t.starts_with("http://") || t.starts_with("https://")) && !t.contains(char::is_whitespace)
}

fn format_code_block(body: &str) -> Option<String> {
    let trimmed = body.trim_matches('\n');
    if trimmed.trim().is_empty() {
        return None;
    }
    let mut max_run = 0usize;
    let mut run = 0usize;
    for b in trimmed.bytes() {
        if b == b'`' {
            run += 1;
            max_run = max_run.max(run);
        } else {
            run = 0;
        }
    }
    let fence = "`".repeat(max_run.max(2) + 1);
    Some(format!("{fence}\n{trimmed}\n{fence}"))
}

fn format_table_rows(map: &serde_json::Map<String, serde_json::Value>) -> Option<String> {
    let rows = map.get("rows")?.as_array()?;
    let title = map
        .get("title")
        .and_then(|v| v.as_str())
        .map(str::trim_end)
        .filter(|t| !t.trim().is_empty())
        .map(str::to_owned);
    let mut lines: Vec<String> = title.into_iter().collect();
    for row in rows {
        let cells = row.as_array().or_else(|| {
            row.as_object()
                .and_then(|obj| obj.get("items").or_else(|| obj.get("cells")))
                .and_then(|v| v.as_array())
        });
        let Some(cells) = cells else {
            continue;
        };
        let line_cells: Vec<&str> = cells.iter().filter_map(|v| v.as_str()).collect();
        if !line_cells.is_empty() {
            lines.push(line_cells.join(" | "));
        }
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn extract_unified_json(value: &serde_json::Value, out: &mut Vec<String>) {
    const SKIP_OBJECT_KEYS: &[&str] = &[
        "citations",
        "sources",
        "attribution",
        "metadata",
        "debug",
        "logging",
        "analytics",
        "tracking",
        "telemetry",
        "style",
        "theme",
        "actions",
        "feedback",
        "suggestions",
        "follow_up_prompts",
    ];
    const BODY_TEXT_KEYS: &[&str] = &[
        "payload",
        "markdown",
        "markdown_text",
        "message_text",
        "text",
        "body",
        "summary",
        "snippet",
    ];
    const META_TEXT_KEYS: &[&str] = &[
        "description",
        "caption",
        "title",
        "subtitle",
        "heading",
        "header",
        "footer",
    ];

    match value {
        serde_json::Value::Array(items) => {
            for item in items {
                extract_unified_json(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            if let Some(blocks) = map.get("code_blocks").and_then(|v| v.as_array()) {
                let body: String = blocks
                    .iter()
                    .filter_map(|b| {
                        let obj = b.as_object()?;
                        obj.get("code_content")
                            .or_else(|| obj.get("content"))
                            .or_else(|| obj.get("text"))
                            .and_then(|v| v.as_str())
                    })
                    .collect();
                if let Some(fenced) = format_code_block(&body) {
                    push_unique_piece(out, &fenced);
                }
            }
            if let Some(typename) = map.get("__typename").and_then(|v| v.as_str())
                && typename.contains("Code")
                && let Some(code) = map
                    .get("code")
                    .or_else(|| map.get("payload"))
                    .or_else(|| map.get("text"))
                    .and_then(|v| v.as_str())
                && let Some(fenced) = format_code_block(code)
            {
                push_unique_piece(out, &fenced);
                return;
            }
            let table_handled = if let Some(table) = format_table_rows(map) {
                push_unique_piece(out, &table);
                true
            } else {
                false
            };
            for key in BODY_TEXT_KEYS {
                if let Some(text) = map.get(*key).and_then(|v| v.as_str()) {
                    push_unique_piece(out, text);
                }
            }
            for key in META_TEXT_KEYS {
                if *key == "title" && table_handled {
                    continue;
                }
                if let Some(text) = map.get(*key).and_then(|v| v.as_str())
                    && !is_bare_url(text)
                {
                    push_unique_piece(out, text);
                }
            }
            if let Some(text) = map
                .get("text_with_entities")
                .and_then(|v| v.get("text"))
                .and_then(|v| v.as_str())
            {
                push_unique_piece(out, text);
            }
            for (key, child) in map {
                let key_str = key.as_str();
                if SKIP_OBJECT_KEYS.contains(&key_str)
                    || matches!(key_str, "code_blocks" | "rows" | "text_with_entities")
                {
                    continue;
                }
                if matches!(
                    child,
                    serde_json::Value::Object(_) | serde_json::Value::Array(_)
                ) {
                    extract_unified_json(child, out);
                }
            }
        }
        _ => {}
    }
}

fn collect_typenames(value: &serde_json::Value, out: &mut Vec<String>) {
    match value {
        serde_json::Value::Array(items) => {
            for item in items {
                collect_typenames(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            if let Some(t) = map.get("__typename").and_then(|v| v.as_str())
                && !out.iter().any(|existing| existing == t)
            {
                out.push(t.to_owned());
            }
            for child in map.values() {
                if matches!(
                    child,
                    serde_json::Value::Object(_) | serde_json::Value::Array(_)
                ) {
                    collect_typenames(child, out);
                }
            }
        }
        _ => {}
    }
}

fn log_unreadable_reply(reply: &AIRichResponseMessage) {
    let sub_len = reply.submessages.len();
    let unified = reply
        .unified_response
        .as_option()
        .and_then(|u| u.data.as_deref());
    let data_len = unified.map_or(0, <[u8]>::len);
    let json_shape = unified.and_then(decode_unified_json).map(|v| {
        let top_keys: Vec<String> = v
            .as_object()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        let mut typenames = Vec::new();
        collect_typenames(&v, &mut typenames);
        (top_keys, typenames)
    });
    match json_shape {
        Some((top_keys, typenames)) => log::info!(
            "unreadable Meta AI reply: submessages={sub_len} unified_set={} data_len={data_len} top_keys={top_keys:?} typenames={typenames:?}",
            reply.unified_response.is_set()
        ),
        None => log::info!(
            "unreadable Meta AI reply: submessages={sub_len} unified_set={} data_len={data_len} (non-JSON)",
            reply.unified_response.is_set()
        ),
    }
}

fn part(part: &AIRichResponseSubMessage) -> Option<String> {
    let mut pieces = Vec::new();
    if let Some(text) = part
        .message_text
        .as_deref()
        .filter(|text| !text.trim().is_empty())
    {
        pieces.push(text.trim_end().to_owned());
    }
    if let Some(code) = part.code_metadata.as_option() {
        let body: String = code
            .code_blocks
            .iter()
            .filter_map(|block| block.code_content.as_deref())
            .collect();
        let body = body.trim_matches('\n');
        if !body.trim().is_empty() {
            pieces.push(format!("```\n{body}\n```"));
        }
    }
    if let Some(table) = part.table_metadata.as_option() {
        let rows = table
            .title
            .iter()
            .filter(|title| !title.trim().is_empty())
            .cloned()
            .chain(
                table
                    .rows
                    .iter()
                    .filter(|row| !row.items.is_empty())
                    .map(|row| row.items.join(" | ")),
            )
            .collect::<Vec<_>>();
        if !rows.is_empty() {
            pieces.push(rows.join("\n"));
        }
    }
    if let Some(text) = part
        .latex_metadata
        .as_option()
        .and_then(|latex| latex.text.as_deref())
        .filter(|text| !text.trim().is_empty())
    {
        pieces.push(text.trim_end().to_owned());
    }
    if let Some(text) = part
        .image_metadata
        .as_option()
        .and_then(|image| image.image_text.as_deref())
        .filter(|text| !text.trim().is_empty())
    {
        pieces.push(text.trim_end().to_owned());
    }
    if let Some(items) = part.content_items_metadata.as_option() {
        use whatsapp_rust::waproto::whatsapp::ai_rich_response_content_items_metadata::ai_rich_response_content_item_metadata::AiRichResponseContentItem;
        for item in &items.items_metadata {
            if let Some(AiRichResponseContentItem::ReelItem(reel)) =
                item.ai_rich_response_content_item.as_ref()
                && let Some(title) = reel
                    .title
                    .as_deref()
                    .filter(|title| !title.trim().is_empty())
            {
                pieces.push(title.trim_end().to_owned());
            }
        }
    }
    (!pieces.is_empty()).then(|| pieces.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::waproto::whatsapp::{
        AIRichResponseCodeMetadata, AIRichResponseMapMetadata, AIRichResponseTableMetadata,
        ai_rich_response_code_metadata::AIRichResponseCodeBlock,
        ai_rich_response_table_metadata::AIRichResponseTableRow,
    };

    fn text(text: &str) -> AIRichResponseSubMessage {
        {
            let mut proto = AIRichResponseSubMessage::default();
            proto.message_text = Some(text.into());
            proto
        }
    }

    fn reply(parts: Vec<AIRichResponseSubMessage>) -> wa::Message {
        {
            let mut proto = wa::Message::default();
            proto.rich_response_message = MessageField::some({
                let mut proto = AIRichResponseMessage::default();
                proto.submessages = parts;
                proto
            });
            // Bot replies carry their bot metadata here.
            proto.message_context_info = MessageField::some(wa::MessageContextInfo::default());
            proto
        }
    }

    #[test]
    fn a_rich_reply_reads_as_one_text_message() {
        let code = {
            let mut proto = AIRichResponseSubMessage::default();
            proto.code_metadata = MessageField::some({
                let mut proto = AIRichResponseCodeMetadata::default();
                proto.code_language = Some("rust".into());
                proto.code_blocks = ["fn main() ", "{}", "\n"]
                    .into_iter()
                    .map(|piece| {
                        let mut proto = AIRichResponseCodeBlock::default();
                        proto.code_content = Some(piece.into());
                        proto
                    })
                    .collect();
                proto
            });
            proto
        };
        let table = {
            let mut proto = AIRichResponseSubMessage::default();
            proto.table_metadata = MessageField::some({
                let mut proto = AIRichResponseTableMetadata::default();
                proto.title = Some("Planets".into());
                proto.rows = vec![
                    {
                        let mut proto = AIRichResponseTableRow::default();
                        proto.items = vec!["Name".into(), "Moons".into()];
                        proto.is_heading = Some(true);
                        proto
                    },
                    {
                        let mut proto = AIRichResponseTableRow::default();
                        proto.items = vec!["Mars".into(), "2".into()];
                        proto.is_heading = None;
                        proto
                    },
                ];
                proto
            });
            proto
        };
        let map = {
            let mut proto = AIRichResponseSubMessage::default();
            proto.map_metadata = MessageField::some(AIRichResponseMapMetadata::default());
            proto
        };
        let message = reply(vec![text("Here you go:\n"), code, table, map]);
        assert_eq!(
            classify(&message),
            Some(Content::text(
                "Here you go:\n\n```\nfn main() {}\n```\n\nPlanets\nName | Moons\nMars | 2"
            ))
        );
    }

    #[test]
    fn a_reply_without_readable_parts_is_a_placeholder() {
        let map = {
            let mut proto = AIRichResponseSubMessage::default();
            proto.map_metadata = MessageField::some(AIRichResponseMapMetadata::default());
            proto
        };
        for message in [reply(Vec::new()), reply(vec![map, text("  ")])] {
            assert_eq!(
                classify(&message),
                Some(Content::Unsupported {
                    what: UNREADABLE.into()
                })
            );
        }
    }

    #[test]
    fn a_reply_keeps_its_quote() {
        let message = {
            let mut proto = wa::Message::default();
            proto.rich_response_message = MessageField::some({
                let mut proto = AIRichResponseMessage::default();
                proto.submessages = vec![text("Answer")];
                proto.context_info = MessageField::some({
                    let mut proto = wa::ContextInfo::default();
                    proto.stanza_id = Some("question".into());
                    proto
                });
                proto
            });
            proto
        };
        assert_eq!(
            context_of(&message).and_then(|context| context.stanza_id.as_deref()),
            Some("question")
        );
    }

    #[test]
    fn an_invocation_shows_the_message_inside_it() {
        let invocation = {
            let mut proto = wa::Message::default();
            proto.bot_invoke_message = MessageField::some({
                let mut proto = wa::message::FutureProofMessage::default();
                proto.message = MessageField::some({
                    let mut proto = wa::Message::default();
                    proto.extended_text_message = MessageField::some({
                        let mut proto = wa::message::ExtendedTextMessage::default();
                        proto.text = Some("@Meta AI what is a moth?".into());
                        proto.context_info = MessageField::some({
                            let mut proto = wa::ContextInfo::default();
                            proto.mentioned_jid = vec!["fixture@bot".into()];
                            proto
                        });
                        proto
                    });
                    proto
                });
                proto
            });
            proto.message_context_info = MessageField::some(wa::MessageContextInfo::default());
            proto
        };
        assert_eq!(
            classify(&invocation),
            Some(Content::text("@Meta AI what is a moth?"))
        );
        assert_eq!(mentioned_of(&invocation), ["fixture@bot"]);
    }

    #[test]
    fn unknown_content_with_context_info_is_a_placeholder_and_metadata_alone_is_not() {
        let unknown = {
            let mut proto = wa::Message::default();
            proto.music_message = MessageField::some({
                let mut proto = wa::message::MusicMessage::default();
                proto.song_uri = Some("https://example.invalid/song".into());
                proto
            });
            proto.message_context_info = MessageField::some(wa::MessageContextInfo::default());
            proto
        };
        assert!(matches!(
            classify(&unknown),
            Some(Content::Unsupported { .. })
        ));
        let metadata = {
            let mut proto = wa::Message::default();
            proto.message_context_info = MessageField::some(wa::MessageContextInfo::default());
            proto
        };
        assert_eq!(classify(&metadata), None);
        let key_share = {
            let mut proto = wa::Message::default();
            proto.sender_key_distribution_message = MessageField::some(Default::default());
            proto.message_context_info = MessageField::some(wa::MessageContextInfo::default());
            proto
        };
        assert_eq!(classify(&key_share), None);
    }

    #[test]
    fn a_unified_response_json_reads_as_text() {
        use whatsapp_rust::waproto::whatsapp::AIRichResponseUnifiedResponse;
        let json = serde_json::json!({
            "response_id": "resp-123",
            "sections": [
                {
                    "view_model": {
                        "__typename": "GenAIHScrollLayoutViewModel",
                        "primitive": {
                            "__typename": "GenAIMarkdownTextUXPrimitive",
                            "payload": "Não há previsão de chuva significativa hoje."
                        }
                    }
                }
            ]
        });
        let mut msg = wa::Message::default();
        msg.rich_response_message = MessageField::some({
            let mut rich = AIRichResponseMessage::default();
            rich.unified_response = MessageField::some({
                let mut u = AIRichResponseUnifiedResponse::default();
                u.data = Some(serde_json::to_vec(&json).unwrap());
                u
            });
            rich
        });
        assert_eq!(
            classify(&msg),
            Some(Content::text(
                "Não há previsão de chuva significativa hoje."
            ))
        );
    }

    #[test]
    fn a_unified_response_base64_and_structured_blocks_read_cleanly() {
        use base64::Engine as _;
        use whatsapp_rust::waproto::whatsapp::AIRichResponseUnifiedResponse;
        let json = serde_json::json!({
            "response_id": "resp-456",
            "citations": [{"url": "https://ignored.example.com", "title": "Should be skipped"}],
            "sections": [
                {
                    "view_model": {
                        "__typename": "GenAIMarkdownTextUXPrimitive",
                        "payload": "Resumo:"
                    }
                },
                {
                    "view_model": {
                        "__typename": "GenAICodeUXPrimitive",
                        "code": "println!(\"hi\");"
                    }
                },
                {
                    "view_model": {
                        "__typename": "GenAITableUXPrimitive",
                        "title": "Previsão",
                        "rows": [
                            {"items": ["Dia", "Clima"]},
                            {"items": ["Hoje", "Sol"]}
                        ]
                    }
                }
            ]
        });
        let encoded =
            base64::engine::general_purpose::STANDARD.encode(serde_json::to_vec(&json).unwrap());
        let mut msg = wa::Message::default();
        msg.rich_response_message = MessageField::some({
            let mut rich = AIRichResponseMessage::default();
            rich.unified_response = MessageField::some({
                let mut u = AIRichResponseUnifiedResponse::default();
                u.data = Some(encoded.into_bytes());
                u
            });
            rich
        });
        assert_eq!(
            classify(&msg),
            Some(Content::text(
                "Resumo:\n\n```\nprintln!(\"hi\");\n```\n\nPrevisão\nDia | Clima\nHoje | Sol"
            ))
        );
    }

    #[test]
    fn a_unified_code_block_preserves_embedded_triple_backticks() {
        use whatsapp_rust::waproto::whatsapp::AIRichResponseUnifiedResponse;
        let json = serde_json::json!({
            "sections": [
                {
                    "view_model": {
                        "__typename": "GenAICodeUXPrimitive",
                        "code": "before\n```\nafter"
                    }
                },
                {
                    "view_model": {
                        "__typename": "GenAIMarkdownTextUXPrimitive",
                        "payload": "Done."
                    }
                }
            ]
        });
        let mut msg = wa::Message::default();
        msg.rich_response_message = MessageField::some({
            let mut rich = AIRichResponseMessage::default();
            rich.unified_response = MessageField::some({
                let mut u = AIRichResponseUnifiedResponse::default();
                u.data = Some(serde_json::to_vec(&json).unwrap());
                u
            });
            rich
        });
        assert_eq!(
            classify(&msg),
            Some(Content::text("````\nbefore\n```\nafter\n````\n\nDone."))
        );
    }
}

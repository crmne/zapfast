//! Meta AI messages.
//!
//! A message that invokes Meta AI arrives wrapped in `bot_invoke_message`, and
//! Meta AI answers with a `rich_response_message`: a list of parts, each text,
//! code, a table, a formula, an image, or a map. The parts that are text at
//! heart become one text message, code in a WhatsApp monospace block; a reply
//! with none of them shows as an unsupported message rather than vanishing.
//! Newer replies leave that list empty and carry the same parts as JSON in
//! `unified_response`, whose layout is only known from the replies seen.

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
        .map(|inner| inner.base_message())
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

/// The JSON of a unified response with its fields in the order Meta AI wrote
/// them. `serde_json::Value` sorts them by name, which would shuffle a reply.
enum Json {
    Null,
    Scalar(String),
    Text(String),
    List(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn as_text(&self) -> Option<&str> {
        match self {
            Json::Text(text) => Some(text),
            _ => None,
        }
    }

    fn as_list(&self) -> Option<&[Json]> {
        match self {
            Json::List(items) => Some(items),
            _ => None,
        }
    }
}

impl<'de> serde::Deserialize<'de> for Json {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Json;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("JSON")
            }
            fn visit_unit<E>(self) -> Result<Json, E> {
                Ok(Json::Null)
            }
            fn visit_bool<E>(self, value: bool) -> Result<Json, E> {
                Ok(Json::Scalar(value.to_string()))
            }
            fn visit_i64<E>(self, value: i64) -> Result<Json, E> {
                Ok(Json::Scalar(value.to_string()))
            }
            fn visit_u64<E>(self, value: u64) -> Result<Json, E> {
                Ok(Json::Scalar(value.to_string()))
            }
            fn visit_f64<E>(self, value: f64) -> Result<Json, E> {
                Ok(Json::Scalar(value.to_string()))
            }
            fn visit_str<E>(self, value: &str) -> Result<Json, E> {
                Ok(Json::Text(value.to_owned()))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut access: A,
            ) -> Result<Json, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = access.next_element()? {
                    items.push(item);
                }
                Ok(Json::List(items))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut access: A,
            ) -> Result<Json, A::Error> {
                let mut fields = Vec::new();
                while let Some(field) = access.next_entry()? {
                    fields.push(field);
                }
                Ok(Json::Object(fields))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

fn unified_response_parts(data: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(value) = decode_unified_json(data) {
        extract_unified_json(&value, &mut out);
    }
    out
}

/// The response's JSON, sent either as it is or in Base64.
fn decode_unified_json(data: &[u8]) -> Option<Json> {
    if let Ok(value) = serde_json::from_slice(data) {
        return Some(value);
    }
    let text = std::str::from_utf8(data).ok()?.trim();
    use base64::Engine as _;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(text)
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(text))
        .ok()?;
    serde_json::from_slice(&decoded).ok()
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

/// A table as its title and one line per row, like [`part`] writes one.
fn format_table_rows(table: &Json) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    for row in table.get("rows")?.as_list()? {
        let cells = row
            .as_list()
            .or_else(|| {
                row.get("items")
                    .or_else(|| row.get("cells"))
                    .and_then(Json::as_list)
            })
            .unwrap_or(std::slice::from_ref(row));
        let cells: Vec<String> = cells.iter().map(table_cell).collect();
        if cells.iter().any(|cell| !cell.is_empty()) {
            lines.push(cells.join(" | "));
        }
    }
    if lines.is_empty() {
        return None;
    }
    if let Some(title) = table
        .get("title")
        .and_then(Json::as_text)
        .map(str::trim_end)
        .filter(|title| !title.trim().is_empty())
    {
        lines.insert(0, title.to_owned());
    }
    Some(lines.join("\n"))
}

/// One cell on one line. An empty cell stays, so the columns after it keep
/// their place.
fn table_cell(cell: &Json) -> String {
    match cell {
        Json::Null => String::new(),
        Json::Text(text) | Json::Scalar(text) => text.trim().to_owned(),
        Json::List(_) | Json::Object(_) => {
            let mut pieces = Vec::new();
            extract_unified_json(cell, &mut pieces);
            pieces.join(" ")
        }
    }
}

fn extract_unified_json(value: &Json, out: &mut Vec<String>) {
    /// What surrounds an answer rather than being part of it.
    const SKIPPED: &[&str] = &[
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
    /// Read before the rest of their object, wherever they stand in it.
    const HEADINGS: &[&str] = &["title", "heading", "header", "subtitle"];
    const BODIES: &[&str] = &[
        "payload",
        "markdown",
        "markdown_text",
        "message_text",
        "text",
        "body",
        "summary",
        "snippet",
    ];
    /// Read like a body, unless they hold only an address.
    const NOTES: &[&str] = &["description", "caption", "footer"];

    let fields = match value {
        Json::List(items) => {
            for item in items {
                extract_unified_json(item, out);
            }
            return;
        }
        Json::Object(fields) => fields,
        _ => return,
    };
    if value
        .get("__typename")
        .and_then(Json::as_text)
        .is_some_and(|name| name.contains("Code"))
        && let Some(code) = ["code", "payload", "text"]
            .into_iter()
            .find_map(|key| value.get(key).and_then(Json::as_text))
        && let Some(fenced) = format_code_block(code)
    {
        push_unique_piece(out, &fenced);
        return;
    }
    let table = format_table_rows(value);
    for key in HEADINGS {
        // The table already starts with its title.
        if table.is_some() && *key == "title" {
            continue;
        }
        if let Some(text) = value.get(key).and_then(Json::as_text)
            && !is_bare_url(text)
        {
            push_unique_piece(out, text);
        }
    }
    for (key, child) in fields {
        let key = key.as_str();
        match (key, child) {
            // Never read again below: nested tables would double the work at
            // every level.
            ("rows", Json::List(_)) => {
                push_unique_piece(out, table.as_deref().unwrap_or_default());
            }
            ("code_blocks", Json::List(blocks)) => {
                let body: String = blocks
                    .iter()
                    .filter_map(|block| {
                        ["code_content", "content", "text"]
                            .into_iter()
                            .find_map(|key| block.get(key).and_then(Json::as_text))
                    })
                    .collect();
                if let Some(fenced) = format_code_block(&body) {
                    push_unique_piece(out, &fenced);
                }
            }
            ("text_with_entities", _) => {
                if let Some(text) = child.get("text").and_then(Json::as_text) {
                    push_unique_piece(out, text);
                }
            }
            (_, Json::Text(text)) => {
                if BODIES.contains(&key) || (NOTES.contains(&key) && !is_bare_url(text)) {
                    push_unique_piece(out, text);
                }
            }
            _ if SKIPPED.contains(&key) => {}
            _ => extract_unified_json(child, out),
        }
    }
}

/// Every `__typename` in the response once, for the log. Whatever does not look
/// like a type name is left out, as it could be anything.
fn collect_typenames<'a>(value: &'a Json, out: &mut Vec<&'a str>) {
    match value {
        Json::List(items) => {
            for item in items {
                collect_typenames(item, out);
            }
        }
        Json::Object(fields) => {
            if let Some(name) = value.get("__typename").and_then(Json::as_text)
                && name.len() <= 64
                && name.bytes().all(|b| b.is_ascii_alphabetic() || b == b'_')
                && !out.contains(&name)
            {
                out.push(name);
            }
            for (_, child) in fields {
                collect_typenames(child, out);
            }
        }
        _ => {}
    }
}

/// Logs the shape of a reply nothing could be read from, never its contents.
fn log_unreadable_reply(reply: &AIRichResponseMessage) {
    let submessages = reply.submessages.len();
    let unified = reply
        .unified_response
        .as_option()
        .and_then(|unified| unified.data.as_deref());
    let bytes = unified.map_or(0, <[u8]>::len);
    let json = unified.and_then(decode_unified_json);
    let mut typenames = Vec::new();
    if let Some(json) = &json {
        collect_typenames(json, &mut typenames);
    }
    log::info!(
        "unreadable Meta AI reply: submessages={submessages} unified_bytes={bytes} json={} typenames={typenames:?}",
        json.is_some()
    );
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
        pieces.extend(format_code_block(&body));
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

    /// A block holding backtick fences of its own stays one block.
    #[test]
    fn a_code_part_is_fenced_longer_than_the_backticks_in_it() {
        let mut code = AIRichResponseSubMessage::default();
        code.code_metadata = MessageField::some({
            let mut proto = AIRichResponseCodeMetadata::default();
            let mut block = AIRichResponseCodeBlock::default();
            block.code_content = Some("before\n````\nafter\n".into());
            proto.code_blocks = vec![block];
            proto
        });
        assert_eq!(
            classify(&reply(vec![code])),
            Some(Content::text("`````\nbefore\n````\nafter\n`````"))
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

    fn unified(json: &str) -> Vec<String> {
        unified_response_parts(json.as_bytes())
    }

    #[test]
    fn a_unified_response_keeps_the_order_it_was_written_in() {
        assert_eq!(
            unified(r#"{"primitive":{"text":"first"},"extra":{"text":"second"},"body":"third"}"#),
            ["first", "second", "third"]
        );
        assert_eq!(
            unified(r#"{"text":"Body","footer":"Note","title":"Heading"}"#),
            ["Heading", "Body", "Note"]
        );
    }

    #[test]
    fn a_unified_table_keeps_cells_that_are_not_plain_text() {
        assert_eq!(
            unified(
                r#"{"title":"Sizes","rows":[
                    {"cells":["A",3,1.5,true]},
                    {"cells":[{"text":"rich"},null,"last"]},
                    {"cells":[null,""]}
                ]}"#
            ),
            ["Sizes\nA | 3 | 1.5 | true\nrich |  | last"]
        );
    }

    #[test]
    fn a_unified_response_without_text_is_a_placeholder() {
        use whatsapp_rust::waproto::whatsapp::AIRichResponseUnifiedResponse;
        for data in [
            &b"not json"[..],
            br#"{"sections":[],"citations":[{"text":"x"}]}"#,
        ] {
            let mut rich = AIRichResponseMessage::default();
            rich.unified_response = MessageField::some({
                let mut proto = AIRichResponseUnifiedResponse::default();
                proto.data = Some(data.to_vec());
                proto
            });
            assert!(matches!(content(&rich), Content::Unsupported { .. }));
        }
    }

    /// Tables nested in cells are read once each: reading a level twice would
    /// take longer than anyone waits at this depth.
    #[test]
    fn deeply_nested_empty_tables_are_read_once() {
        let depth = 40;
        let json = format!(
            "{}null{}",
            r#"{"rows":[["#.repeat(depth),
            "]]}".repeat(depth)
        );
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(unified(&json));
        });
        let parts = finished
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("read in time");
        assert!(parts.is_empty());
    }

    #[test]
    fn a_unified_table_keeps_its_other_headings_and_loose_rows() {
        assert_eq!(
            unified(r#"{"title":"T","heading":"Sizes","rows":[["A",3],{"text":"loose"}]}"#),
            ["Sizes", "T\nA | 3\nloose"]
        );
    }

    #[test]
    fn only_type_names_reach_the_log() {
        let json: Json = serde_json::from_str(
            r#"[{"__typename":"GenAIMap_View"},{"__typename":"call 555 0100"},{"__typename":"x5550100"}]"#,
        )
        .unwrap();
        let mut names = Vec::new();
        collect_typenames(&json, &mut names);
        assert_eq!(names, ["GenAIMap_View"]);
    }
}

//! Meta AI and bot rich-response messages.
//!
//! A message that invokes Meta AI arrives wrapped in `bot_invoke_message`, and
//! bots answer with a `rich_response_message`: either a `unified_response`
//! JSON payload of layout view models and UX primitives, or legacy
//! `submessages` (text, code, tables, formulas, images, or maps). The parts
//! that are text at heart become one text message, code in a WhatsApp
//! monospace block; a reply with none of them shows as an unsupported message
//! rather than vanishing.

use std::collections::HashMap;

use super::*;
use serde_json::Value;
use whatsapp_rust::waproto::whatsapp::AIRichResponseMessage;
use whatsapp_rust::waproto::whatsapp::AIRichResponseSubMessage;

/// What an unreadable reply is called in its placeholder.
const UNREADABLE: &str = "Meta AI reply";

/// Maximum nesting depth when unwrapping `{{key}}...{{/key}}` inline-entity
/// placeholders inside unified-response markdown text.
const MAX_ENTITY_DEPTH: usize = 8;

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
    let (unified_parts, status_parts) = reply
        .unified_response
        .as_option()
        .and_then(|unified| unified.data.as_deref())
        .map(unified_content)
        .unwrap_or_default();
    let parts = if !unified_parts.is_empty() {
        unified_parts
    } else {
        let legacy: Vec<String> = reply.submessages.iter().filter_map(part).collect();
        if !legacy.is_empty() {
            legacy
        } else {
            status_parts
        }
    };
    if parts.is_empty() {
        return Content::Unsupported {
            what: UNREADABLE.to_owned(),
        };
    }
    Content::Text {
        text: parts.join("\n\n"),
        preview: None,
    }
}

/// Extracts readable parts from a `GenAIUnifiedResponse` UTF-8 JSON payload.
///
/// Primary content parts (text, code, tables, formulas, cards) are returned
/// first. Progress/thinking status titles are collected separately so they
/// only appear when no real content exists yet (for example while a bot is
/// still thinking) and never clutter a completed answer.
fn unified_content(data: &[u8]) -> (Vec<String>, Vec<String>) {
    let Ok(root) = serde_json::from_slice::<Value>(data) else {
        return (Vec::new(), Vec::new());
    };
    let Some(sections) = root.get("sections").and_then(Value::as_array) else {
        return (Vec::new(), Vec::new());
    };
    let mut parts = Vec::new();
    let mut status = Vec::new();
    for section in sections {
        let Some(view_model) = section.get("view_model").and_then(Value::as_object) else {
            continue;
        };
        if let Some(primitive) = view_model.get("primitive") {
            collect_primitive(primitive, &mut parts, &mut status);
        }
        if let Some(primitives) = view_model.get("primitives").and_then(Value::as_array) {
            for primitive in primitives {
                collect_primitive(primitive, &mut parts, &mut status);
            }
        }
    }
    (parts, status)
}

fn collect_primitive(primitive: &Value, parts: &mut Vec<String>, status: &mut Vec<String>) {
    let Some(kind) = primitive.get("__typename").and_then(Value::as_str) else {
        return;
    };
    match kind {
        "GenAIMarkdownTextUXPrimitive" | "FOATextPrimitive" => {
            if let Some(text) = markdown_primitive_text(primitive) {
                parts.push(text);
            }
        }
        "GenAIMetadataTextPrimitive" | "GenAILabelPrimitive" => {
            if let Some(text) = non_empty_trimmed_end(primitive.get("text").and_then(Value::as_str))
            {
                parts.push(text);
            }
        }
        "GenAICodeUXPrimitive" => {
            if let Some(blocks) = primitive.get("code_blocks").and_then(Value::as_array) {
                let body: String = blocks
                    .iter()
                    .filter_map(|block| block.get("content").and_then(Value::as_str))
                    .collect();
                let body = body.trim_matches('\n');
                if !body.trim().is_empty() {
                    parts.push(format!("```\n{body}\n```"));
                }
            }
        }
        "GenATableUXPrimitive" | "GenAITableUXPrimitive" => {
            if let Some(rows) = primitive.get("rows").and_then(Value::as_array) {
                let formatted: Vec<String> = rows
                    .iter()
                    .filter_map(|row| {
                        let cells: Vec<String> = row
                            .get("cells")
                            .and_then(Value::as_array)
                            .map(|items| {
                                items
                                    .iter()
                                    .filter_map(Value::as_str)
                                    .map(ToOwned::to_owned)
                                    .collect()
                            })
                            .unwrap_or_default();
                        let cells = if cells.iter().any(|cell| !cell.trim().is_empty()) {
                            cells
                        } else {
                            row.get("markdown_cells")
                                .and_then(Value::as_array)
                                .map(|items| {
                                    items
                                        .iter()
                                        .map(|cell| {
                                            markdown_primitive_text(cell).unwrap_or_default()
                                        })
                                        .collect()
                                })
                                .unwrap_or_default()
                        };
                        (!cells.is_empty() && cells.iter().any(|cell| !cell.trim().is_empty()))
                            .then(|| cells.join(" | "))
                    })
                    .collect();
                if !formatted.is_empty() {
                    parts.push(formatted.join("\n"));
                }
            }
        }
        "GenAILatexUXPrimitive" => {
            let expr = primitive
                .get("item")
                .and_then(|item| item.get("latex_expression"))
                .and_then(Value::as_str)
                .filter(|expr| !expr.trim().is_empty())
                .or_else(|| {
                    primitive
                        .get("latex_expression")
                        .and_then(Value::as_str)
                        .filter(|expr| !expr.trim().is_empty())
                });
            if let Some(expr) = expr {
                parts.push(expr.trim_end().to_owned());
            }
        }
        "GenAITaskPrimitive" => {
            let lines: Vec<String> = [
                non_empty_trimmed_end(primitive.get("title").and_then(Value::as_str)),
                non_empty_trimmed_end(primitive.get("subtitle").and_then(Value::as_str)),
            ]
            .into_iter()
            .flatten()
            .collect();
            if !lines.is_empty() {
                parts.push(lines.join("\n"));
            }
        }
        "GenAIProductItemCardPrimitive" => {
            if let Some(title) =
                non_empty_trimmed_end(primitive.get("title").and_then(Value::as_str))
            {
                parts.push(title);
            }
        }
        "GenAIBotThinkingStatusPrimitive" | "GenAIBotProgressStatusPrimitive" => {
            if let Some(title) =
                non_empty_trimmed_end(primitive.get("title").and_then(Value::as_str))
            {
                status.push(title);
            }
        }
        _ => {}
    }
}

fn non_empty_trimmed_end(text: Option<&str>) -> Option<String> {
    text.filter(|text| !text.trim().is_empty())
        .map(|text| text.trim_end().to_owned())
}

fn markdown_primitive_text(primitive: &Value) -> Option<String> {
    let raw = primitive.get("text").and_then(Value::as_str)?;
    let entities = parse_inline_entities(primitive.get("inline_entities"));
    let resolved = resolve_inline_entities(raw, &entities, 0);
    non_empty_trimmed_end(Some(&resolved))
}

/// What an inline entity stands for in the text around it.
enum InlineEntity<'a> {
    /// A web link, with the name it goes by when the text gives none.
    Link { url: &'a str, label: &'a str },
    /// Anything else that reads as plain text.
    Text(&'a str),
}

impl InlineEntity<'_> {
    /// The entity as text, under the label the message wrapped, if any. A link
    /// keeps its address, as `[label](address)`, the way bots write their own.
    fn show(&self, wrapped: &str) -> String {
        match self {
            Self::Link { url, label } => {
                let label = if wrapped.trim().is_empty() {
                    label.trim()
                } else {
                    wrapped
                };
                if label.is_empty() || label == *url {
                    (*url).to_owned()
                } else if label.contains(&format!("]({url})")) {
                    // Already written as a link to this very address.
                    label.to_owned()
                } else {
                    format!("[{label}]({url})")
                }
            }
            Self::Text(text) if wrapped.trim().is_empty() => (*text).to_owned(),
            Self::Text(_) => wrapped.to_owned(),
        }
    }
}

/// Whether an address opens in a browser, whatever the case of its scheme.
fn is_web_address(url: &str) -> bool {
    ["https://", "http://"].iter().any(|scheme| {
        url.get(..scheme.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    })
}

fn parse_inline_entities(value: Option<&Value>) -> HashMap<&str, InlineEntity<'_>> {
    let mut entities = HashMap::new();
    for item in value.and_then(Value::as_array).into_iter().flatten() {
        let (Some(key), Some(meta)) = (
            item.get("key").and_then(Value::as_str),
            item.get("metadata"),
        ) else {
            continue;
        };
        let field = |name: &str| {
            meta.get(name)
                .and_then(Value::as_str)
                .filter(|text| !text.trim().is_empty())
        };
        let entity = match meta.get("__typename").and_then(Value::as_str) {
            Some("GenAILatexItem") => field("latex_expression").map(InlineEntity::Text),
            Some("GenAIInlineLinkItem") => match field("url") {
                Some(url) if is_web_address(url) => Some(InlineEntity::Link {
                    url,
                    label: field("display_name").unwrap_or_default(),
                }),
                url => field("display_name").or(url).map(InlineEntity::Text),
            },
            Some("GenAIDeepLinkItem") => field("text")
                .or_else(|| field("deeplink_url"))
                .map(InlineEntity::Text),
            _ => None,
        };
        if let Some(entity) = entity {
            entities.insert(key, entity);
        }
    }
    entities
}

/// The key a `{{key}}` or `{{/key}}` tag names, given the text after its
/// `{{` or `{{/`.
fn tag_key(after: &str) -> Option<&str> {
    let end = after.find(|c: char| c.is_whitespace() || matches!(c, '{' | '}' | '/'))?;
    (end > 0 && after[end..].starts_with("}}")).then(|| &after[..end])
}

/// Replaces the `{{key}}label{{/key}}` tags of a `GenAIMarkdownTextUXPrimitive`
/// with what they read as: the entity named by the key, else the label alone.
/// A `{{...}}` that is never closed stays as written.
fn resolve_inline_entities(
    input: &str,
    entities: &HashMap<&str, InlineEntity<'_>>,
    depth: usize,
) -> String {
    if depth >= MAX_ENTITY_DEPTH || !input.contains("{{") {
        return input.to_owned();
    }
    // Where each key is last closed, so that looking for the end of a tag never
    // runs through the rest of a long text in vain.
    let last_closed: HashMap<&str, usize> = input
        .match_indices("{{/")
        .filter_map(|(at, tag)| Some((tag_key(&input[at + tag.len()..])?, at)))
        .collect();
    let mut out = String::with_capacity(input.len());
    let mut from = 0;
    while let Some(open) = input[from..].find("{{").map(|at| from + at) {
        out.push_str(&input[from..open]);
        from = open + 2;
        let closed = tag_key(&input[from..]).and_then(|key| {
            let label = from + key.len() + 2;
            last_closed.get(key).filter(|last| **last >= label)?;
            let close_tag = format!("{{{{/{key}}}}}");
            let close = label + input[label..].find(&close_tag)?;
            Some((key, &input[label..close], close + close_tag.len()))
        });
        let Some((key, label, end)) = closed else {
            out.push_str("{{");
            continue;
        };
        let label = resolve_inline_entities(label, entities, depth + 1);
        match entities.get(key) {
            Some(entity) => out.push_str(&entity.show(&label)),
            None => out.push_str(&label),
        }
        from = end;
    }
    out.push_str(&input[from..]);
    out
}

impl Worker {
    /// Reclassifies previously unsupported Meta AI / bot rich-response
    /// placeholders once unified-response payloads can be read. Edited rows
    /// are left untouched because live edits do not overwrite the stored raw
    /// protobuf.
    pub(super) fn backfill_bot_replies(&mut self) {
        const KEY: &str = "unified_bot_replies";
        if self.archive.meta(KEY).ok().flatten().as_deref() == Some("1") {
            return;
        }
        let upgrade = || -> rusqlite::Result<usize> {
            let mut updated = 0;
            for (chat, id, raw) in self.archive.unsupported_kind_with_raw(UNREADABLE)? {
                let Ok(message) = wa::Message::decode_from_slice(&raw) else {
                    continue;
                };
                let Some(content @ Content::Text { .. }) = classify(&message) else {
                    continue;
                };
                if let Some(row) = self.archive.message(&chat, &id)?
                    && !row.edited
                    && self.archive.set_content(&chat, &id, &content, false)?
                {
                    updated += 1;
                }
            }
            self.archive.set_meta(KEY, "1")?;
            Ok(updated)
        };
        match upgrade() {
            Ok(updated) if updated > 0 => {
                log::info!("reclassified {updated} archived bot replies");
                self.emit_chats();
            }
            Ok(_) => {}
            Err(error) => log::warn!("could not upgrade archived bot replies: {error}"),
        }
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

    fn unified_reply(json: serde_json::Value) -> wa::Message {
        let mut proto = wa::Message::default();
        proto.rich_response_message = MessageField::some({
            let mut rich = AIRichResponseMessage::default();
            rich.message_type = Some(
                whatsapp_rust::waproto::whatsapp::AIRichResponseMessageType::AI_RICH_RESPONSE_TYPE_STANDARD,
            );
            rich.unified_response = MessageField::some({
                let mut unified =
                    whatsapp_rust::waproto::whatsapp::AIRichResponseUnifiedResponse::default();
                unified.data = Some(serde_json::to_vec(&json).unwrap());
                unified
            });
            rich
        });
        proto.message_context_info = MessageField::some(wa::MessageContextInfo::default());
        proto
    }

    #[test]
    fn a_unified_response_reads_markdown_code_tables_and_layouts() {
        let message = unified_reply(serde_json::json!({
            "response_id": "fixture-response-1",
            "passthrough_payload": {
                "__typename": "XMSGGenAIJarvisPayload",
                "envelope_schema_version": "1",
                "jarvis_envelope": "opaque"
            },
            "sections": [
                {
                    "view_model": {
                        "__typename": "GenAISingleLayoutViewModel",
                        "primitive": {
                            "__typename": "GenAIBotThinkingStatusPrimitive",
                            "title": "Searched 3 pages",
                            "is_in_progress": false
                        }
                    }
                },
                {
                    "view_model": {
                        "__typename": "GenAISingleLayoutViewModel",
                        "primitive": {
                            "__typename": "GenAIMarkdownTextUXPrimitive",
                            "text": "Here is the summary:\n"
                        }
                    }
                },
                {
                    "view_model": {
                        "__typename": "GenAIVStackLayoutViewModel",
                        "primitives": [
                            {
                                "__typename": "GenAICodeUXPrimitive",
                                "language": "rust",
                                "code_blocks": [
                                    { "content": "fn answer() -> u32 ", "type": "DEFAULT" },
                                    { "content": "{ 42 }\n", "type": "DEFAULT" }
                                ]
                            },
                            {
                                "__typename": "GenATableUXPrimitive",
                                "rows": [
                                    { "cells": ["Planet", "Moons"], "is_header": true },
                                    {
                                        "cells": [],
                                        "markdown_cells": [
                                            { "__typename": "GenAIMarkdownTextUXPrimitive", "text": "Mars" },
                                            { "__typename": "GenAIMarkdownTextUXPrimitive", "text": "2" }
                                        ]
                                    },
                                    {
                                        "cells": ["", " "],
                                        "markdown_cells": [{ "text": "Earth" }, { "text": "1" }]
                                    }
                                ]
                            },
                            {
                                "__typename": "GenAILatexUXPrimitive",
                                "item": { "latex_expression": "E = mc^2" }
                            },
                            {
                                "__typename": "GenAIImagePrimitive",
                                "full_image": { "url": "https://example.invalid/img.png" }
                            },
                            {
                                "__typename": "GenAIDividerPrimitive",
                                "type": "HORIZONTAL_LINE"
                            }
                        ]
                    }
                }
            ]
        }));
        assert_eq!(
            classify(&message),
            Some(Content::text(
                "Here is the summary:\n\n```\nfn answer() -> u32 { 42 }\n```\n\nPlanet | Moons\nMars | 2\nEarth | 1\n\nE = mc^2"
            ))
        );
    }

    #[test]
    fn unified_response_resolves_inline_entities_without_breaking_mustache() {
        let message = unified_reply(serde_json::json!({
            "response_id": "fixture-response-2",
            "sections": [
                {
                    "view_model": {
                        "__typename": "GenAISingleLayoutViewModel",
                        "primitive": {
                            "__typename": "GenAIMarkdownTextUXPrimitive",
                            "text": "Read {{IE_0}}the guide{{/IE_0}}, formula {{IE_1}}{{/IE_1}}, cite{{IE_2}}{{/IE_2}}, link {{IE_3}}{{/IE_3}}, keep {{name}} and {{#list}}item{{/list}}.",
                            "inline_entities": [
                                {
                                    "key": "IE_0",
                                    "metadata": {
                                        "__typename": "GenAIInlineLinkItem",
                                        "url": "https://example.invalid/guide",
                                        "display_name": "Guide"
                                    }
                                },
                                {
                                    "key": "IE_1",
                                    "metadata": {
                                        "__typename": "GenAILatexItem",
                                        "latex_expression": "a^2 + b^2 = c^2"
                                    }
                                },
                                {
                                    "key": "IE_2",
                                    "metadata": {
                                        "__typename": "GenAISearchCitationItem"
                                    }
                                },
                                {
                                    "key": "IE_3",
                                    "metadata": {
                                        "__typename": "GenAIDeepLinkItem",
                                        "deeplink_url": "whatsapp://settings",
                                        "text": "Settings"
                                    }
                                }
                            ]
                        }
                    }
                }
            ]
        }));
        assert_eq!(
            classify(&message),
            Some(Content::text(
                "Read [the guide](https://example.invalid/guide), formula a^2 + b^2 = c^2, cite, link Settings, keep {{name}} and {{#list}}item{{/list}}."
            ))
        );
    }

    #[test]
    fn inline_links_and_formulas_keep_what_they_stand_for() {
        let entities = serde_json::json!([
            { "key": "A", "metadata": { "__typename": "GenAIInlineLinkItem",
                "url": "https://example.invalid/a", "display_name": "Site A" } },
            { "key": "B", "metadata": { "__typename": "GenAIInlineLinkItem",
                "url": "https://example.invalid/b" } },
            { "key": "C", "metadata": { "__typename": "GenAIInlineLinkItem",
                "url": "javascript:alert(1)", "display_name": "Site C" } },
            { "key": "D", "metadata": { "__typename": "GenAIInlineLinkItem",
                "url": "HTTPS://example.invalid/d" } },
            { "key": "E", "metadata": { "__typename": "GenAILatexItem",
                "latex_expression": "a^2" } }
        ]);
        let entities = parse_inline_entities(Some(&entities));
        for (written, read) in [
            ("{{A}}here{{/A}}", "[here](https://example.invalid/a)"),
            ("{{A}}{{/A}}", "[Site A](https://example.invalid/a)"),
            ("{{B}}{{/B}}", "https://example.invalid/b"),
            (
                "{{A}}https://example.invalid/a{{/A}}",
                "https://example.invalid/a",
            ),
            (
                "{{A}}[here](https://example.invalid/a){{/A}}",
                "[here](https://example.invalid/a)",
            ),
            (
                "{{A}}https://example.invalid/a-2{{/A}}",
                "[https://example.invalid/a-2](https://example.invalid/a)",
            ),
            (
                "{{A}}[here](https://example.invalid/a-2){{/A}}",
                "[[here](https://example.invalid/a-2)](https://example.invalid/a)",
            ),
            ("{{C}}{{/C}}", "Site C"),
            ("{{D}}guide{{/D}}", "[guide](HTTPS://example.invalid/d)"),
            ("{{E}} {{/E}}", "a^2"),
            ("{{X}}as written{{/X}}", "as written"),
            ("{{/A}} {{A}} ação", "{{/A}} {{A}} ação"),
        ] {
            assert_eq!(resolve_inline_entities(written, &entities, 0), read);
        }
    }

    #[test]
    fn unclosed_inline_tags_stay_as_written() {
        for unit in ["{{", "{{a}}", "{{/a}}", "{{/", "{{a"] {
            let text = format!("{{{{/a}}}}{}", unit.repeat(50_000));
            assert!(resolve_inline_entities(&text, &HashMap::new(), 0) == text);
        }
    }

    #[test]
    fn unified_response_falls_back_to_submessages_then_thinking_status_then_unsupported() {
        // Malformed or image-only unified_response falls back to legacy submessages.
        let mut with_fallback = unified_reply(serde_json::json!({
            "response_id": "fixture-3",
            "sections": [
                {
                    "view_model": {
                        "__typename": "GenAISingleLayoutViewModel",
                        "primitive": { "__typename": "GenAIImagePrimitive" }
                    }
                }
            ]
        }));
        with_fallback
            .rich_response_message
            .get_or_insert_default()
            .submessages = vec![text("Fallback text")];
        assert_eq!(
            classify(&with_fallback),
            Some(Content::text("Fallback text"))
        );

        // Thinking-only unified_response shows its status title when no content exists yet.
        let thinking = unified_reply(serde_json::json!({
            "response_id": "fixture-4",
            "sections": [
                {
                    "view_model": {
                        "__typename": "GenAISingleLayoutViewModel",
                        "primitive": {
                            "__typename": "GenAIBotThinkingStatusPrimitive",
                            "title": "Searching…",
                            "is_in_progress": true
                        }
                    }
                }
            ]
        }));
        assert_eq!(classify(&thinking), Some(Content::text("Searching…")));

        // Image-only unified_response with no submessages stays an unsupported placeholder.
        let image_only = unified_reply(serde_json::json!({
            "response_id": "fixture-5",
            "sections": [
                {
                    "view_model": {
                        "__typename": "GenAISingleLayoutViewModel",
                        "primitive": { "__typename": "GenAIImagePrimitive" }
                    }
                }
            ]
        }));
        assert_eq!(
            classify(&image_only),
            Some(Content::Unsupported {
                what: UNREADABLE.into()
            })
        );

        // Invalid JSON in unified_response.data without submessages stays unsupported.
        let mut broken = wa::Message::default();
        broken.rich_response_message = MessageField::some({
            let mut rich = AIRichResponseMessage::default();
            rich.unified_response = MessageField::some({
                let mut unified =
                    whatsapp_rust::waproto::whatsapp::AIRichResponseUnifiedResponse::default();
                unified.data = Some(b"{not valid json".to_vec());
                unified
            });
            rich
        });
        assert_eq!(
            classify(&broken),
            Some(Content::Unsupported {
                what: UNREADABLE.into()
            })
        );
    }

    #[test]
    fn backfill_upgrades_unedited_unified_bot_replies_and_skips_edited_ones() {
        use super::super::receipt_tests::{PEER, worker};
        use crate::model::{Delivery, Message};

        let (mut worker, _events, _inbox, _wa) = worker();
        worker.archive.ensure_chat(PEER, "Assistant").unwrap();

        let unedited_proto = unified_reply(serde_json::json!({
            "response_id": "fixture-backfill-1",
            "sections": [
                {
                    "view_model": {
                        "__typename": "GenAISingleLayoutViewModel",
                        "primitive": {
                            "__typename": "GenAIMarkdownTextUXPrimitive",
                            "text": "Recovered bot answer"
                        }
                    }
                }
            ]
        }));
        let edited_proto = unified_reply(serde_json::json!({
            "response_id": "fixture-backfill-2",
            "sections": [
                {
                    "view_model": {
                        "__typename": "GenAISingleLayoutViewModel",
                        "primitive": {
                            "__typename": "GenAIMarkdownTextUXPrimitive",
                            "text": "Stale first chunk"
                        }
                    }
                }
            ]
        }));
        let unreadable_proto = unified_reply(serde_json::json!({
            "response_id": "fixture-backfill-3",
            "sections": [
                {
                    "view_model": {
                        "__typename": "GenAISingleLayoutViewModel",
                        "primitive": { "__typename": "GenAIImagePrimitive" }
                    }
                }
            ]
        }));

        let placeholder = |id: &str, timestamp: i64, edited: bool| Message {
            id: id.into(),
            chat: PEER.into(),
            sender: PEER.into(),
            sender_name: Some("Assistant".into()),
            from_me: false,
            timestamp,
            content: Content::Unsupported {
                what: UNREADABLE.into(),
            },
            status: Delivery::None,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            history_order: None,
            edited,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        };

        worker
            .archive
            .insert_message(
                &placeholder("m-unedited", 100, false),
                Some(&unedited_proto.encode_to_vec()),
            )
            .unwrap();
        worker
            .archive
            .insert_message(
                &placeholder("m-edited", 101, true),
                Some(&edited_proto.encode_to_vec()),
            )
            .unwrap();
        worker
            .archive
            .insert_message(
                &placeholder("m-unreadable", 102, false),
                Some(&unreadable_proto.encode_to_vec()),
            )
            .unwrap();

        worker.backfill_bot_replies();

        assert_eq!(
            worker
                .archive
                .message(PEER, "m-unedited")
                .unwrap()
                .unwrap()
                .content,
            Content::text("Recovered bot answer")
        );
        assert_eq!(
            worker
                .archive
                .message(PEER, "m-edited")
                .unwrap()
                .unwrap()
                .content,
            Content::Unsupported {
                what: UNREADABLE.into()
            }
        );
        assert_eq!(
            worker
                .archive
                .message(PEER, "m-unreadable")
                .unwrap()
                .unwrap()
                .content,
            Content::Unsupported {
                what: UNREADABLE.into()
            }
        );
        assert_eq!(
            worker
                .archive
                .meta("unified_bot_replies")
                .unwrap()
                .as_deref(),
            Some("1")
        );
    }
}

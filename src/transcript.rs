//! WhatsApp-style text for selections across messages:
//! `[22:41, 8/18/2026] Ada: message`.
//!
//! Each frame registers its message bodies and headers. The output hook adds
//! those headers when a selection spans multiple messages.

/// Rewrites copied message text in `output_hook`, after egui's selection hook.
pub struct CopyAnnotator {
    /// Message bodies drawn during the frame, in order.
    pub rows: std::sync::Arc<std::sync::Mutex<Vec<Row>>>,
}

impl egui::plugin::Plugin for CopyAnnotator {
    fn debug_name(&self) -> &'static str {
        "zapfast-transcript"
    }

    fn output_hook(&mut self, ctx: &egui::Context, output: &mut egui::FullOutput) {
        // A right-click also ends egui's selection, but its menu copies what
        // was selected until then. Any other press, or Escape, forgets it.
        let (ended, extends) = ctx.input(|input| {
            let pointer = &input.pointer;
            let pressed =
                pointer.any_pressed() && !pointer.button_pressed(egui::PointerButton::Secondary);
            (
                pressed || input.key_pressed(egui::Key::Escape),
                pressed && input.modifiers.shift,
            )
        });
        if ended {
            ctx.data_mut(|data| {
                data.remove::<SelectedText>(selected_text_id());
                let pressed = data.get_temp::<egui::Id>(pressed_message_id());
                data.remove::<egui::Id>(pressed_message_id());
                // A shift-click moves the selection's other end, so it still
                // starts in the message it started in.
                let started = data
                    .get_temp::<egui::Id>(selection_start_id())
                    .filter(|_| extends)
                    .or(pressed);
                if let Some(message) = started {
                    data.insert_temp(selection_start_id(), message);
                } else {
                    data.remove::<egui::Id>(selection_start_id());
                }
            });
        }
        let rows = self.rows.lock().unwrap_or_else(|p| p.into_inner());
        if rows.is_empty() {
            return;
        }
        for command in &mut output.platform_output.commands {
            if let egui::OutputCommand::CopyText(text) = command
                && let Some(refined) = refine(text, &rows)
            {
                *text = refined;
            }
            if let egui::OutputCommand::TextSelectionSettled(text) = command {
                let text = refine(text, &rows).unwrap_or_else(|| text.clone());
                ctx.data_mut(|data| {
                    if let Some(message) = data.get_temp::<egui::Id>(selection_start_id()) {
                        data.insert_temp(selected_text_id(), SelectedText { message, text });
                    }
                });
            }
        }
    }
}

/// Text selected with the pointer, and the message it was selected in.
#[derive(Clone)]
pub(crate) struct SelectedText {
    /// The message's menu, as its bubble names it.
    pub message: egui::Id,
    pub text: String,
}

/// Where a message says that the pointer was pressed on it in this frame.
pub(crate) fn pressed_message_id() -> egui::Id {
    egui::Id::unique("zapfast-pressed-message")
}

/// Where the message in which the selection started is kept.
fn selection_start_id() -> egui::Id {
    egui::Id::unique("zapfast-selection-start")
}

/// Where the [`SelectedText`] waits for a right-click's menu.
pub(crate) fn selected_text_id() -> egui::Id {
    egui::Id::unique("zapfast-selected-text")
}

/// The first of the characters that stand in for emoji while text is selected.
///
/// egui copies a selection's text without saying where it was, and every emoji
/// is laid out as the same placeholder. With a character of its own, each one
/// says which emoji it is. Unicode leaves this whole plane unassigned, so no
/// message has them.
const FIRST_MARK: u32 = 0xA_0000;

/// Whether text is selected, or may be by the end of this frame.
pub(crate) fn selecting(ui: &egui::Ui) -> bool {
    ui.input(|input| input.pointer.primary_down())
        || ui
            .ctx()
            .plugin_opt::<egui::text_selection::LabelSelectionState>()
            .is_some_and(|plugin| plugin.lock().has_selection())
}

/// Registers selectable text for this frame's copies. While text is selected,
/// each emoji in `row` and in the `galley` to paint gets its own mark.
pub(crate) fn register(
    ui: &egui::Ui,
    rows: &std::sync::Mutex<Vec<Row>>,
    mut row: Row,
    galley: &mut std::sync::Arc<egui::Galley>,
) {
    let mut rows = rows.lock().unwrap_or_else(|p| p.into_inner());
    if !row.placements.is_empty() && selecting(ui) {
        let before: usize = rows.iter().map(|row| row.placements.len()).sum();
        let mut marks = (FIRST_MARK + before as u32..).filter_map(char::from_u32);
        row.body = row
            .body
            .chars()
            .map(|character| match character {
                crate::emoji::PLACEHOLDER => marks.next().unwrap_or(character),
                _ => character,
            })
            .collect();
        let galley = std::sync::Arc::make_mut(galley);
        std::sync::Arc::make_mut(&mut galley.job)
            .text
            .clone_from(&row.body);
    }
    rows.push(row);
}

/// One drawn message body with its copy header and emoji placeholders.
#[derive(Clone, Debug, Default)]
pub struct Row {
    pub header: String,
    pub body: String,
    /// The body with the marks it was written with, for a copy of all of it.
    pub source: Option<String>,
    pub placements: Vec<String>,
    /// Non-text message description:
    /// "\[photo\]", "\[video\]", "\[document: notes.pdf\]", and so on.
    pub marker: Option<String>,
    /// Preformatted reactions, such as " (❤️ Roberta)".
    pub reactions: String,
    /// Preformatted reply context:
    /// `(replying to Roberta: "…")`.
    pub quote: Option<String>,
}

impl Row {
    /// Formats one transcript line from its available parts.
    pub(crate) fn line(&self, body: &str) -> String {
        let mut line = self.header.clone();
        if let Some(quote) = &self.quote {
            line.push_str(quote);
            line.push(' ');
        }
        if let Some(marker) = &self.marker {
            line.push_str(marker);
            if !body.is_empty() {
                line.push(' ');
            }
        }
        line.push_str(body);
        line.push_str(&self.reactions);
        line
    }

    /// Returns this segment of the body, or, where that is all of it, the
    /// body as it was written.
    fn written<'a>(&'a self, segment: &'a str) -> &'a str {
        self.source
            .as_deref()
            .filter(|_| segment.len() == self.body.len())
            .unwrap_or(segment)
    }
}

/// Restores emoji and adds headers for multi-message selections. Returns
/// `None` for unrelated or unchanged copied text.
pub fn refine(copied: &str, rows: &[Row]) -> Option<String> {
    let text = annotate(copied, rows).or_else(|| {
        // All of one message is copied as it was written.
        rows.iter()
            .filter(|row| row.body == copied)
            .find_map(|row| row.source.clone())
    });
    // Part of one only needs emoji restored.
    let text = restore(text.as_deref().unwrap_or(copied), rows);
    (text != copied).then_some(text)
}

/// Puts the emoji back in place of their marks.
fn restore(text: &str, rows: &[Row]) -> String {
    let emoji: Vec<&str> = rows
        .iter()
        .flat_map(|row| row.placements.iter().map(String::as_str))
        .collect();
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        let index = u32::from(character).checked_sub(FIRST_MARK);
        match index.and_then(|index| emoji.get(index as usize)) {
            Some(emoji) => out.push_str(emoji),
            None => out.push(character),
        }
    }
    out
}

/// Adds a header per message when copied text spans multiple rows.
///
/// Matches egui's copied tail, complete middle bodies, and final head.
pub fn annotate(copied: &str, rows: &[Row]) -> Option<String> {
    for start in 0..rows.len() {
        if let Some(lines) = walk(copied, &rows[start..])
            && lines.len() >= 2
        {
            return Some(lines.join("\n"));
        }
    }
    None
}

/// Parses a copied tail followed by later rows into annotated lines.
fn walk(copied: &str, rows: &[Row]) -> Option<Vec<String>> {
    let row = rows.first()?;
    // Try the longest tail first because the selection continues into the next row.
    for cut in 0..row.body.len() {
        if !row.body.is_char_boundary(cut) {
            continue;
        }
        let part = &row.body[cut..];
        let Some(rest) = copied.strip_prefix(part) else {
            continue;
        };
        let line = row.line(row.written(part));
        if rest.is_empty() {
            return Some(vec![line]);
        }
        if let Some(mut tail) = follow(rest, &rows[1..]) {
            tail.insert(0, line);
            return Some(tail);
        }
    }
    None
}

/// Parses complete middle bodies and the final partial body after a separator.
/// Non-text rows crossed by the selection contribute their message kind.
fn follow(copied: &str, rows: &[Row]) -> Option<Vec<String>> {
    let remaining = copied
        .strip_prefix("\n\n")
        .or_else(|| copied.strip_prefix('\n'))?;
    if remaining.is_empty() {
        return None;
    }
    let mut passed: Vec<String> = Vec::new();
    for (skipped, row) in rows.iter().enumerate() {
        if row.body.is_empty() {
            if row.marker.is_some() {
                passed.push(row.line(""));
            }
            continue;
        }
        // The remaining text is the final body's prefix.
        if row.body.starts_with(remaining) {
            passed.push(row.line(row.written(remaining)));
            return Some(passed);
        }
        // This complete body is followed by more copied text.
        if let Some(rest) = remaining.strip_prefix(row.body.as_str())
            && let Some(tail) = follow(rest, &rows[skipped + 1..])
        {
            passed.push(row.line(row.written(&row.body)));
            passed.extend(tail);
            return Some(passed);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(header: &str, body: &str) -> Row {
        Row {
            header: header.to_owned(),
            body: body.to_owned(),
            ..Default::default()
        }
    }

    fn rows() -> Vec<Row> {
        vec![
            row("[22:41, 8/18/2026] Carmine: ", "the analyzer is crazy good"),
            row(
                "[18:21, 8/30/2026] Ada: ",
                "Hello from France!\nSee you soon",
            ),
            row("[18:27, 8/30/2026] Carmine: ", "Sure I'll take a look"),
        ]
    }

    /// All of a message is copied with its marks, so it pastes formatted;
    /// part of one is copied as it reads.
    #[test]
    fn a_whole_message_keeps_its_marks() {
        let mut rows = rows();
        rows[1].source = Some("*Hello* from France!\nSee you _soon_".to_owned());
        assert_eq!(
            refine("Hello from France!\nSee you soon", &rows).as_deref(),
            Some("*Hello* from France!\nSee you _soon_")
        );
        assert_eq!(refine("Hello from", &rows), None);
        assert_eq!(
            refine("good\nHello from France!\nSee you soon\nSure", &rows).as_deref(),
            Some(
                "[22:41, 8/18/2026] Carmine: good\n\
                 [18:21, 8/30/2026] Ada: *Hello* from France!\nSee you _soon_\n\
                 [18:27, 8/30/2026] Carmine: Sure"
            )
        );
    }

    #[test]
    fn a_span_of_messages_gets_a_header_each() {
        let copied = "crazy good\nHello from France!\nSee you soon\nSure";
        assert_eq!(
            annotate(copied, &rows()).as_deref(),
            Some(
                "[22:41, 8/18/2026] Carmine: crazy good\n\
                 [18:21, 8/30/2026] Ada: Hello from France!\nSee you soon\n\
                 [18:27, 8/30/2026] Carmine: Sure"
            )
        );
        // egui may insert a blank line between bubbles.
        let gapped = "good\n\nHello from France!\nSee you soon";
        assert_eq!(
            annotate(gapped, &rows()).as_deref(),
            Some(
                "[22:41, 8/18/2026] Carmine: good\n\
                 [18:21, 8/30/2026] Ada: Hello from France!\nSee you soon"
            )
        );
    }

    #[test]
    fn within_one_message_nothing_changes() {
        assert_eq!(annotate("analyzer is crazy", &rows()), None);
        assert_eq!(annotate("the analyzer is crazy good", &rows()), None);
        assert_eq!(annotate("something else entirely", &rows()), None);
        assert_eq!(annotate("", &rows()), None);
        assert_eq!(annotate("anything", &[]), None);
    }

    #[test]
    fn emoji_come_back_out_of_their_marks() {
        let [cake, balloon] = [0, 1].map(|n| char::from_u32(FIRST_MARK + n).unwrap());
        let rows = vec![Row {
            header: "[9:00, 1/2/2026] Ada: ".to_owned(),
            body: format!("well {cake} done {balloon}"),
            placements: vec!["🎂".to_owned(), "🎈".to_owned()],
            ..Default::default()
        }];
        // Single-message copy: restore emoji without a header.
        assert_eq!(
            refine(&format!("{cake} done {balloon}"), &rows).as_deref(),
            Some("🎂 done 🎈")
        );
        assert_eq!(
            refine(&format!("done {balloon}"), &rows).as_deref(),
            Some("done 🎈")
        );
        assert_eq!(
            refine(&balloon.to_string(), &rows).as_deref(),
            Some("🎈"),
            "not the first one in the message"
        );
        assert_eq!(refine("well", &rows), None, "nothing to do");
        // Multi-message copy: restore emoji and add headers.
        let mut both = rows.clone();
        both.push(Row {
            header: "[9:01, 1/2/2026] Ada: ".to_owned(),
            body: "and again".to_owned(),
            placements: Vec::new(),
            ..Default::default()
        });
        assert_eq!(
            refine(&format!("done {balloon}\nand again"), &both).as_deref(),
            Some("[9:00, 1/2/2026] Ada: done 🎈\n[9:01, 1/2/2026] Ada: and again")
        );
    }

    #[test]
    fn a_swept_over_picture_is_named_and_an_unknown_stays_silent() {
        let mut photo = row("[9:01, 1/2/2026] Ada: ", "");
        photo.marker = Some("[photo]".to_owned());
        let with_gap = vec![
            row("[9:00, 1/2/2026] Ada: ", "before the picture"),
            photo,
            row("[9:02, 1/2/2026] Ada: ", "after the picture"),
        ];
        let copied = "the picture\n\nafter the picture";
        assert_eq!(
            annotate(copied, &with_gap).as_deref(),
            Some(
                "[9:00, 1/2/2026] Ada: the picture\n[9:01, 1/2/2026] Ada: [photo]\n[9:02, 1/2/2026] Ada: after the picture"
            )
        );
        let silent = vec![
            row("[9:00, 1/2/2026] Ada: ", "before the picture"),
            row("[9:01, 1/2/2026] Ada: ", ""),
            row("[9:02, 1/2/2026] Ada: ", "after the picture"),
        ];
        assert_eq!(
            annotate(copied, &silent).as_deref(),
            Some("[9:00, 1/2/2026] Ada: the picture\n[9:02, 1/2/2026] Ada: after the picture")
        );
    }

    #[test]
    fn reactions_quotes_and_kinds_ride_along() {
        let mut first = row("[9:00, 1/2/2026] Ada: ", "look at this");
        first.marker = Some("[photo]".to_owned());
        first.reactions = " (❤️ You)".to_owned();
        let mut second = row("[9:05, 1/2/2026] You: ", "lovely");
        second.quote = Some("(replying to Ada: \"look at this\")".to_owned());
        let copied = "at this\nlovely";
        assert_eq!(
            annotate(copied, &[first, second]).as_deref(),
            Some(
                "[9:00, 1/2/2026] Ada: [photo] at this (❤️ You)\n[9:05, 1/2/2026] You: (replying to Ada: \"look at this\") lovely"
            )
        );
    }
}

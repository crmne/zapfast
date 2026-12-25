//! The soft keyboard.
//!
//! An Android keyboard edits a view's text, and suggests and corrects by what
//! it reads there. `TextInput.java` is that view, unseen: it holds a copy of
//! the field that has the focus. What the keyboard does to the copy arrives
//! here as an [`Edit`] and is done to the field as egui events; what happens
//! to the field any other way (a tap that moves the cursor, a sent message)
//! goes back to the copy after the frame ([`Keyboard::follow`]).
//!
//! The two sides run on threads of their own, so every edit is numbered. The
//! copy takes the field's text only when it comes with the number of the
//! copy's newest edit; otherwise a letter typed meanwhile would be undone.

use egui::{Event, ImeEvent, Key, Modifiers};
use jni::objects::JValue;

/// Something the keyboard did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit {
    /// Moves the cursor by `before` characters, deletes `delete` characters
    /// before it, types `insert` and moves it by `after`.
    Text {
        sequence: i64,
        before: i32,
        delete: usize,
        insert: String,
        after: i32,
    },
    /// A key that is no text, by its Android key code.
    Key { sequence: i64, code: i32 },
}

impl Edit {
    fn sequence(&self) -> i64 {
        match self {
            Self::Text { sequence, .. } | Self::Key { sequence, .. } => *sequence,
        }
    }
}

fn press(events: &mut Vec<Event>, key: Key) {
    for pressed in [true, false] {
        events.push(Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
    }
}

fn step(events: &mut Vec<Event>, by: i32) {
    let key = if by < 0 {
        Key::ArrowLeft
    } else {
        Key::ArrowRight
    };
    for _ in 0..by.unsigned_abs() {
        press(events, key);
    }
}

/// egui's name for the Android keys a keyboard sends besides text.
fn key(code: i32) -> Option<Key> {
    Some(match code {
        19 => Key::ArrowUp,
        20 => Key::ArrowDown,
        21 => Key::ArrowLeft,
        22 => Key::ArrowRight,
        61 => Key::Tab,
        66 | 160 => Key::Enter,
        67 => Key::Backspace,
        112 => Key::Delete,
        122 => Key::Home,
        123 => Key::End,
        _ => return None,
    })
}

/// The events that do `edit` to the focused field.
fn events(edit: &Edit) -> Vec<Event> {
    let mut events = Vec::new();
    match edit {
        Edit::Text {
            before,
            delete,
            insert,
            after,
            ..
        } => {
            step(&mut events, *before);
            if *delete > 0 {
                events.push(Event::Ime(ImeEvent::DeleteSurrounding {
                    before_chars: *delete,
                    after_chars: 0,
                }));
            }
            // egui takes a new line only as the key that makes one.
            for (index, line) in insert.split('\n').enumerate() {
                if index > 0 {
                    press(&mut events, Key::Enter);
                }
                if !line.is_empty() {
                    events.push(Event::Text(line.to_owned()));
                }
            }
            step(&mut events, *after);
        }
        Edit::Key { code, .. } => {
            if let Some(key) = key(*code) {
                press(&mut events, key);
            }
        }
    }
    events
}

/// The field that has the focus, as the keyboard was last told of it.
#[derive(Default)]
pub struct Keyboard {
    /// The newest edit egui has been given.
    applied: i64,
    field: Option<egui::Id>,
    /// Where the field is, to tell a tap on it.
    rect: Option<egui::Rect>,
    text: String,
    told: Option<(i64, String, usize, usize)>,
}

impl Keyboard {
    /// Adds what the keyboard did since the last frame to `input`.
    pub fn feed(&mut self, edits: Vec<Edit>, input: &mut egui::RawInput) {
        // The keyboard stays away once it was dismissed, though the field
        // keeps its focus; a tap on the field brings it back.
        let tapped = self.rect.is_some_and(|rect| {
            input.events.iter().any(|event| {
                matches!(event, Event::PointerButton { pos, pressed: false, .. } if rect.contains(*pos))
            })
        });
        if tapped {
            super::tell("showKeyboard");
        }
        for edit in edits {
            self.applied = self.applied.max(edit.sequence());
            input.events.extend(events(&edit));
        }
    }

    /// Shows the keyboard while a text field has the focus, and keeps its
    /// copy of the text current. Call it at the end of a frame.
    ///
    /// `composer` is the message field's text, which also changes with no
    /// word from egui: sending a message empties it. `digits` says that the
    /// field takes a phone number, which has a keyboard of its own.
    pub fn follow(&mut self, ctx: &egui::Context, composer: &str, digits: bool) {
        let ime = ctx.output(|output| output.ime.clone());
        let Some(ime) = ime else {
            self.rect = None;
            if self.field.take().is_some() {
                self.text.clear();
                self.told = None;
                super::tell("hideKeyboard");
            }
            return;
        };
        self.rect = Some(ime.rect);
        let Some(focused) = ctx.memory(|memory| memory.focused()) else {
            return;
        };
        let secret = matches!(ime.purpose, egui::IMEPurpose::Password);
        let moved = self.field.replace(focused) != Some(focused);
        if moved {
            self.text.clear();
            self.told = None;
        }
        // egui says what a field holds when it gets the focus and whenever
        // its text or selection changes.
        ctx.output(|output| {
            for event in &output.events {
                if let Some(text) = &event.widget_info().current_text_value {
                    self.text.clone_from(text);
                }
            }
        });
        if focused == crate::ui::conversation::composer_id() && self.text != composer {
            composer.clone_into(&mut self.text);
        }
        // A password reads as dots here, which is no text to correct.
        if secret {
            self.text.clear();
        }
        let length = self.text.chars().count();
        let (from, to) = egui::TextEdit::load_state(ctx, focused)
            .and_then(|state| state.cursor.char_range())
            .map_or((length, length), |range| {
                let (a, b) = (range.primary.index.0, range.secondary.index.0);
                (a.min(b).min(length), a.max(b).min(length))
            });
        let now = (self.applied, self.text.clone(), from, to);
        if self.told.as_ref() == Some(&now) {
            return;
        }
        super::with_activity("syncText", |env, activity| {
            let text = env.new_string(&now.1)?;
            env.call_method(
                activity,
                "syncText",
                "(JLjava/lang/String;IIZZZ)V",
                &[
                    JValue::Long(now.0),
                    JValue::Object(&text),
                    JValue::Int(from as i32),
                    JValue::Int(to as i32),
                    JValue::Bool(secret.into()),
                    JValue::Bool(digits.into()),
                    JValue::Bool(moved.into()),
                ],
            )
            .map(|_| ())
        });
        self.told = Some(now);
    }
}

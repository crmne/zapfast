//! Optional capitalization for new, manually sent text messages.

pub(crate) fn capitalize_message(mut text: String, enabled: bool) -> String {
    if !enabled {
        return text;
    }
    let start = text.trim_start_matches(|c: char| c.is_whitespace() || "¿¡(\"'«“‘".contains(c));
    let word = start.split_whitespace().next().unwrap_or_default();
    let is_uri = word
        .split_once(':')
        .is_some_and(|(_, body)| !body.is_empty() && reqwest::Url::parse(word).is_ok());
    if let Some(first) = word.chars().next()
        && first.is_lowercase()
        && !word.contains('@')
        && !is_uri
        && crate::markup::links(word).is_empty()
    {
        let offset = text.len() - start.len();
        let initial = offset..offset + first.len_utf8();
        text.replace_range(initial, &first.to_uppercase().to_string());
    }
    text
}

#[cfg(test)]
#[test]
fn capitalize_message_examples() {
    for (input, expected) in [
        ("¿¡  «árbol»!?", "¿¡  «Árbol»!?"),
        ("a\u{301}nimo", "A\u{301}nimo"),
        ("hola https://example.org/a", "Hola https://example.org/a"),
        ("nota: hola", "Nota: hola"),
        ("tel: call me", "Tel: call me"),
        ("sms:", "Sms:"),
        ("¿tel: otro?", "¿Tel: otro?"),
        ("hola, qué tal", "Hola, qué tal"),
        ("¿cómo estás?", "¿Cómo estás?"),
        ("«¡ánimo!»", "«¡Ánimo!»"),
        ("  ñandú", "  Ñandú"),
        ("hola Ana, uso WhatsApp", "Hola Ana, uso WhatsApp"),
        ("hola\nqué tal", "Hola\nqué tal"),
    ] {
        assert_eq!(capitalize_message(input.into(), true), expected);
    }
    for input in [
        "",
        "Vale",
        "tel:123",
        "callto:alice",
        "web+demo:123",
        "urn:isbn:123",
        "«callto:alice»",
        "sms:12345",
        "geo:40.4,-3.7",
        "magnet:?xt=urn:example",
        "«https://example.org/a»",
        "¿@ana hola?",
        "🙂hola",
        "¿¡",
        "https://example.org/a",
        "example.org/path",
        "ana@example.org",
        "@ana hola",
        "🙂 hola",
        "`code`",
    ] {
        assert_eq!(capitalize_message(input.into(), true), input);
    }
}

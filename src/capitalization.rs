//! Optional capitalization for new, manually sent text messages.

pub(crate) fn capitalize_message(mut text: String, enabled: bool) -> String {
    if !enabled {
        return text;
    }
    let opening = |c: char| c.is_whitespace() || "¿¡(\"'«“‘".contains(c);
    let start =
        crate::markup::opening_text(text.trim_start_matches(opening)).trim_start_matches(opening);
    let word = start
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .trim_end_matches(['*', '_', '~', '»', '”', '’']);
    let is_uri = word
        .split_once(':')
        .is_some_and(|(_, body)| !body.is_empty() && reqwest::Url::parse(word).is_ok());
    if let Some(first) = word.chars().next()
        && first.is_lowercase()
        && !is_uri
        && !crate::markup::starts_with_link(word)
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
        ("*hola*", "*Hola*"),
        ("_hola Ana_", "_Hola Ana_"),
        ("~hola~", "~Hola~"),
        ("*_¿cómo estás?_*", "*_¿Cómo estás?_*"),
        ("¿*hola*?", "¿*Hola*?"),
        ("hello,@ana", "Hello,@ana"),
        ("hola,@ana.es", "Hola,@ana.es"),
        ("hola,@ana y Luis", "Hola,@ana y Luis"),
        ("*hola,@ana*", "*Hola,@ana*"),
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
        "o'connor@example.org",
        "ana@example.rs",
        "¿o'connor+news@example.org?",
        "*o'connor@example.org*",
        "ana@sub.example.md,",
        "«o'connor@example.rs»",
        "ana@example.photography",
        "@ana hola",
        "🙂 hola",
        "`code`",
        "```hola```",
        "*`hola`*",
        "_variable",
        "*_variable*",
        "«_ana@example.org_»",
        "*sin cerrar",
        "*https://example.org/a*",
        "_example.org_",
        "*ana@example.org*",
        "ana+tag@example.org",
        "*@ana hola*",
    ] {
        assert_eq!(capitalize_message(input.into(), true), input);
    }
}

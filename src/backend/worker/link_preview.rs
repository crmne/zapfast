//! Read a page's title, description and picture from its HTML head, and
//! refuse hosts that point at the reader's own machine or network.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use crate::model::{ComposedPreview, LinkPreview};

const USER_AGENT: &str = concat!("ZapFast/", env!("CARGO_PKG_VERSION"));
/// Page and picture together.
const TOTAL_TIME: Duration = Duration::from_secs(5);
/// The end of `TOTAL_TIME` kept for parsing the page, a head of at most
/// `MAX_PAGE` bytes, after reading stops.
const PARSE_TIME: Duration = Duration::from_millis(500);
/// Reading stops where the head ends; this bounds a page whose head does not.
/// Some heads are long: YouTube's tags start about 760 KiB in.
const MAX_PAGE: usize = 2 * 1024 * 1024;
const MAX_IMAGE: usize = 2 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;
const THUMB_SIDE: u32 = 300;
const MIN_SIDE: u32 = 16;
/// The widest or tallest picture worth decoding, and the most memory its
/// decoder may ask for.
const MAX_SOURCE_SIDE: u32 = 8192;
const MAX_DECODE_BYTES: u64 = 64 * 1024 * 1024;
const JPEG_QUALITY: u8 = 70;
const TITLE_CHARS: usize = 300;
const DESCRIPTION_CHARS: usize = 600;

/// What a page says about itself, for the preview under an outgoing link.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct PageMeta {
    pub title: Option<String>,
    pub description: Option<String>,
    /// Already resolved against the page's address; always http or https.
    pub image: Option<String>,
}

/// Read the metadata from the part of `html` before `</head>` or `<body`.
/// Open Graph wins over Twitter cards, which win over the plain tags.
pub(super) fn parse_page(html: &str, base: &reqwest::Url) -> PageMeta {
    let end = head_end_after(html.as_bytes(), 0).unwrap_or(html.len());
    let mut metas: Vec<(String, String)> = Vec::new();
    let mut title_tag = None;
    scan_tags(&html.as_bytes()[..end], |tag, text| {
        let tag = &html[tag];
        if tag_is(tag.as_bytes(), b"meta") {
            let attrs = attributes(&tag[5..]);
            let mut key = None;
            let mut content = None;
            for (name, value) in attrs {
                match name.as_str() {
                    "property" | "name" if key.is_none() => key = Some(value),
                    "content" if content.is_none() => content = Some(value),
                    _ => {}
                }
            }
            if let (Some(key), Some(content)) = (key, content) {
                metas.push((key.trim().to_ascii_lowercase(), content));
            }
        } else if title_tag.is_none() && tag_is(tag.as_bytes(), b"title") {
            title_tag = Some(decode(&html[text]));
        }
    });

    let first = |keys: &[&str], limit: usize| {
        keys.iter().find_map(|wanted| {
            metas
                .iter()
                .filter(|(key, _)| key == wanted)
                .find_map(|(_, value)| clean(value, limit))
        })
    };
    let title = first(&["og:title", "twitter:title"], TITLE_CHARS)
        .or_else(|| title_tag.and_then(|text| clean(&text, TITLE_CHARS)));
    let description = first(
        &["og:description", "twitter:description", "description"],
        DESCRIPTION_CHARS,
    );
    let image = ["og:image", "twitter:image"].iter().find_map(|wanted| {
        metas
            .iter()
            .filter(|(key, _)| key == wanted)
            .find_map(|(_, value)| resolve(value, base))
    });
    PageMeta {
        title,
        description,
        image,
    }
}

/// Match the name after the opening `<` up to a tag name boundary.
fn tag_is(tag: &[u8], name: &[u8]) -> bool {
    tag.get(1..1 + name.len())
        .is_some_and(|found| found.eq_ignore_ascii_case(name))
        && tag.get(1 + name.len()).copied().is_some_and(ends_name)
}

/// The attributes of a tag whose name has been read, with lowercase names and
/// decoded values.
fn attributes(input: &str) -> Vec<(String, String)> {
    let bytes = input.as_bytes();
    let skip_space = |mut i: usize| {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        i
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'>' => break,
            c if c.is_ascii_whitespace() || c == b'/' => i += 1,
            _ => {
                let start = i;
                // A name always takes its first byte, even a stray '='.
                i += 1;
                while i < bytes.len()
                    && !bytes[i].is_ascii_whitespace()
                    && !matches!(bytes[i], b'=' | b'>' | b'/')
                {
                    i += 1;
                }
                let name = input[start..i].to_ascii_lowercase();
                i = skip_space(i);
                if bytes.get(i) != Some(&b'=') {
                    continue;
                }
                i = skip_space(i + 1);
                let value = match bytes.get(i) {
                    Some(&quote @ (b'"' | b'\'')) => {
                        let from = i + 1;
                        let to = input[from..]
                            .find(quote as char)
                            .map_or(bytes.len(), |n| from + n);
                        i = (to + 1).min(bytes.len());
                        &input[from..to]
                    }
                    _ => {
                        let from = i;
                        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>'
                        {
                            i += 1;
                        }
                        let value = &input[from..i];
                        // A self-closing slash ends the tag, not the value.
                        if bytes.get(i) == Some(&b'>') {
                            value.strip_suffix('/').unwrap_or(value)
                        } else {
                            value
                        }
                    }
                };
                out.push((name, decode(value)));
            }
        }
    }
    out
}

/// Collapse whitespace and cap at `limit` characters; `None` if nothing is left.
fn clean(text: &str, limit: usize) -> Option<String> {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    // `take` cuts on a character boundary.
    let capped: String = words.chars().take(limit).collect();
    let capped = capped.trim_end().to_owned();
    (!capped.is_empty()).then_some(capped)
}

/// Replace the named entities pages use and numeric references.
fn decode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        // Only the next 11 bytes can hold the `;`, so a page full of `&`
        // costs a constant each, not a scan of the rest.
        let decoded = rest.as_bytes()[1..]
            .iter()
            .take(11)
            .position(|&byte| byte == b';')
            .and_then(|n| entity(rest.get(1..1 + n)?).map(|c| (c, n + 2)));
        match decoded {
            Some((c, used)) => {
                // `&#0;` and the like would put control characters in a title.
                if !c.is_control() {
                    out.push(c);
                }
                rest = &rest[used..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn entity(name: &str) -> Option<char> {
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some('\u{a0}'),
        "ndash" => Some('\u{2013}'),
        "mdash" => Some('\u{2014}'),
        "hellip" => Some('\u{2026}'),
        "lsquo" => Some('\u{2018}'),
        "rsquo" => Some('\u{2019}'),
        "ldquo" => Some('\u{201c}'),
        "rdquo" => Some('\u{201d}'),
        "laquo" => Some('\u{ab}'),
        "raquo" => Some('\u{bb}'),
        "middot" => Some('\u{b7}'),
        "bull" => Some('\u{2022}'),
        "copy" => Some('\u{a9}'),
        "reg" => Some('\u{ae}'),
        "trade" => Some('\u{2122}'),
        "euro" => Some('\u{20ac}'),
        "pound" => Some('\u{a3}'),
        "yen" => Some('\u{a5}'),
        "deg" => Some('\u{b0}'),
        "times" => Some('\u{d7}'),
        "eacute" => Some('\u{e9}'),
        "egrave" => Some('\u{e8}'),
        "aacute" => Some('\u{e1}'),
        "agrave" => Some('\u{e0}'),
        "uuml" => Some('\u{fc}'),
        "ouml" => Some('\u{f6}'),
        "auml" => Some('\u{e4}'),
        "Uuml" => Some('\u{dc}'),
        "Ouml" => Some('\u{d6}'),
        "Auml" => Some('\u{c4}'),
        "szlig" => Some('\u{df}'),
        "ccedil" => Some('\u{e7}'),
        "ntilde" => Some('\u{f1}'),
        _ => {
            let digits = name.strip_prefix('#')?;
            let code = match digits.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => digits.parse().ok()?,
            };
            char::from_u32(code)
        }
    }
}

/// The picture's address against the page's, if it is a web address.
fn resolve(value: &str, base: &reqwest::Url) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let url = base.join(value).ok()?;
    matches!(url.scheme(), "http" | "https").then(|| url.into())
}

/// Whether `ip` is the machine itself or a private, link-local or shared
/// address, which a preview fetch must never reach.
pub(super) fn is_local_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => local_v4(ip),
        IpAddr::V6(ip) => local_v6(ip),
    }
}

fn local_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_multicast()
        // 0.0.0.0/8, "this network", which includes the unspecified address.
        || a == 0
        // 240.0.0.0/4 reserved, which includes the broadcast address.
        || a >= 240
        // 100.64.0.0/10, carrier-grade NAT.
        || (a == 100 && b & 0xc0 == 64)
        // 192.0.0.0/24, protocol assignments.
        || (a == 192 && b == 0 && c == 0)
        // 198.18.0.0/15, benchmarking.
        || (a == 198 && b & 0xfe == 18)
}

fn local_v6(ip: Ipv6Addr) -> bool {
    let seg = ip.segments();
    let first = seg[0];
    let embedded = |high: u16, low: u16| {
        let [a, b] = high.to_be_bytes();
        let [c, d] = low.to_be_bytes();
        local_v4(Ipv4Addr::new(a, b, c, d))
    };
    ip.is_loopback()
        || ip.is_unspecified()
        // fc00::/7 unique-local, fe80::/10 link-local and fec0::/10 site-local.
        || first & 0xfe00 == 0xfc00
        || first & 0xffc0 == 0xfe80
        || first & 0xffc0 == 0xfec0
        // ff00::/8 multicast.
        || first & 0xff00 == 0xff00
        || ip.to_ipv4_mapped().is_some_and(local_v4)
        // ::a.b.c.d, the deprecated IPv4-compatible form.
        || seg[..6] == [0; 6]
        // 64:ff9b::/96 (NAT64) and 2002::/16 (6to4) reach their embedded address.
        || (seg[..6] == [0x64, 0xff9b, 0, 0, 0, 0] && embedded(seg[6], seg[7]))
        || (first == 0x2002 && embedded(seg[1], seg[2]))
}

/// `localhost`, `*.localhost` and `*.local` (mDNS), in any case, with or
/// without the root dot.
pub(super) fn is_local_name(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local")
}

/// Whether a link may be fetched going by its text alone: a web address whose
/// host is not a local name or a local address. Names that resolve to local
/// addresses are the fetcher's to catch.
pub(super) fn literal_host_allowed(url: &reqwest::Url) -> bool {
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    // IPv6 literals come bracketed.
    match host.trim_matches(['[', ']']).parse::<IpAddr>() {
        Ok(ip) => !is_local_ip(ip),
        Err(_) => !is_local_name(host),
    }
}

/// Shrink a picture to at most 300 px on its long side and encode it as JPEG.
/// Pictures too small to be worth showing, and anything undecodable, give `None`.
pub(super) fn thumbnail(bytes: &[u8]) -> Option<Vec<u8>> {
    // A small file can claim a huge picture: the header's size is checked
    // against the limits when the decoder is made, before any pixel is read.
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_SIDE);
    limits.max_image_height = Some(MAX_SOURCE_SIDE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    if image.width() < MIN_SIDE || image.height() < MIN_SIDE {
        return None;
    }
    // `thumbnail` would also enlarge a small picture.
    let image = if image.width() > THUMB_SIDE || image.height() > THUMB_SIDE {
        image.thumbnail(THUMB_SIDE, THUMB_SIDE)
    } else {
        image
    };
    // Transparent areas would turn black as plain RGB: lay them on white.
    let mut rgb = image::RgbImage::new(image.width(), image.height());
    for (x, y, pixel) in image.to_rgba8().enumerate_pixels() {
        let [r, g, b, a] = pixel.0;
        let over = |c: u8| ((u16::from(c) * u16::from(a) + 255 * (255 - u16::from(a))) / 255) as u8;
        rgb.put_pixel(x, y, image::Rgb([over(r), over(g), over(b)]));
    }
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY)
        .encode(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .ok()?;
    Some(out)
}

/// Resolves names itself so that a name pointing at the reader's own network
/// is refused, and the connection goes to the addresses that were checked.
struct GuardedResolver;

impl reqwest::dns::Resolve for GuardedResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move {
            let found: Vec<std::net::SocketAddr> =
                tokio::net::lookup_host((name.as_str(), 0)).await?.collect();
            if found.is_empty() || found.iter().any(|addr| is_local_ip(addr.ip())) {
                return Err("the address is not public".into());
            }
            Ok(Box::new(found.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// The page up to where its head ends, which is all `parse_page` reads, or
/// `MAX_PAGE` bytes. A head cut short, by the cap, at `deadline` or by a failed
/// read, keeps only its whole tags, so a page that stalls or breaks off still
/// gives what its head named. A page that simply ends loses only a tag it left
/// unfinished, so the text of a title it never closed stays.
async fn read_head(mut response: reqwest::Response, deadline: tokio::time::Instant) -> Vec<u8> {
    let mut body = Vec::new();
    loop {
        let chunk = match tokio::time::timeout_at(deadline, response.chunk()).await {
            Ok(Ok(Some(chunk))) => chunk,
            Ok(Ok(None)) => {
                if let Some(start) = scan_tags(&body, |_, _| {}).open_tag {
                    body.truncate(start);
                }
                break;
            }
            Ok(Err(_)) | Err(_) => {
                body.truncate(whole_tags_end(&body));
                break;
            }
        };
        let scanned = body.len();
        body.extend_from_slice(&chunk);
        if let Some(end) = head_end_after(&body, scanned).filter(|&end| end <= MAX_PAGE) {
            body.truncate(end);
            break;
        }
        if body.len() >= MAX_PAGE {
            body.truncate(MAX_PAGE);
            body.truncate(whole_tags_end(&body));
            break;
        }
    }
    body
}

/// Where `</head>` or `<body` first starts in `body` after its first `scanned`
/// bytes, including a marker split across that point.
fn head_end_after(body: &[u8], scanned: usize) -> Option<usize> {
    const MARKERS: [&[u8]; 2] = [b"</head>", b"<body"];
    let from = scanned.saturating_sub(b"</head>".len() - 1);
    (from..body.len()).find(|&at| {
        MARKERS.iter().any(|marker| {
            body.get(at..at + marker.len())
                .is_some_and(|found| found.eq_ignore_ascii_case(marker))
        })
    })
}

/// How much of `head` runs through the last `>` that closes a tag. A `>`
/// inside a quoted attribute value closes nothing, so a cut there cannot leave
/// half a value for `parse_page` to read as a title. The text of a script, a
/// style, a title or a comment is not markup, so its `<` and quotes open
/// nothing either.
fn whole_tags_end(head: &[u8]) -> usize {
    scan_tags(head, |_, _| {}).whole
}

/// Where a head's markup stands at its last byte.
struct TagScan {
    /// How much runs through the last `>` that closes a tag.
    whole: usize,
    /// Where a tag still open at the end starts.
    open_tag: Option<usize>,
}

/// Visit each complete tag and the text it encloses for script, style and
/// title. An unclosed text element runs to the end of the head.
fn scan_tags(head: &[u8], mut visit: impl FnMut(Range<usize>, Range<usize>)) -> TagScan {
    let mut whole = 0;
    let mut tag_start = None;
    // As `attributes` reads them: a quote opens a value only right after `=`.
    let mut after_equals = false;
    let mut quote = None;
    let mut at = 0;
    while let Some(&byte) = head.get(at) {
        if let Some(open) = quote {
            if byte == open {
                quote = None;
            }
        } else if let Some(start) = tag_start {
            if byte == b'>' {
                tag_start = None;
                after_equals = false;
                whole = at + 1;
                let mut text_end = whole;
                if let Some(name) = text_element(&head[start..whole]) {
                    let text = &head[whole..];
                    text_end += end_tag_in(text, name).unwrap_or(text.len());
                }
                visit(start..whole, whole..text_end);
                at = text_end;
                continue;
            } else if after_equals && matches!(byte, b'"' | b'\'') {
                quote = Some(byte);
                after_equals = false;
            } else if byte == b'=' {
                after_equals = true;
            } else if !byte.is_ascii_whitespace() {
                after_equals = false;
            }
        } else if head[at..].starts_with(b"<!--") {
            // A comment's text is not markup: skip it through its `-->`.
            match head[at + 2..].windows(3).position(|found| found == b"-->") {
                Some(length) => {
                    at += 2 + length + 3;
                    whole = at;
                    continue;
                }
                // The rest is the comment's text, not a tag.
                None => break,
            }
        } else if byte == b'<' {
            tag_start = Some(at);
        }
        at += 1;
    }
    TagScan {
        whole,
        open_tag: tag_start,
    }
}

/// The name of the element `tag`, from its `<`, starts if its text is not
/// markup: `script` and `style` (raw text) and `title` (escapable raw text).
fn text_element(tag: &[u8]) -> Option<&'static [u8]> {
    [&b"script"[..], b"style", b"title"]
        .into_iter()
        .find(|name| tag_is(tag, name))
}

/// Where the end tag `</name`, followed by the end of its name, first starts
/// in `text`; `</scripture` does not end a script.
fn end_tag_in(text: &[u8], name: &[u8]) -> Option<usize> {
    let length = name.len() + 3;
    text.windows(length).position(|found| {
        found.starts_with(b"</")
            && found[2..2 + name.len()].eq_ignore_ascii_case(name)
            && ends_name(found[length - 1])
    })
}

fn ends_name(byte: u8) -> bool {
    byte.is_ascii_whitespace() || matches!(byte, b'>' | b'/')
}

/// The body up to `limit` bytes, and whether more followed.
async fn read_body(mut response: reqwest::Response, limit: usize) -> Option<(Vec<u8>, bool)> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        body.extend_from_slice(&chunk);
        if body.len() > limit {
            body.truncate(limit);
            return Some((body, true));
        }
    }
    Some((body, false))
}

/// Makes SOCKS proxies resolve the target name themselves, so it is never
/// looked up on this computer. Credentials and other schemes are unchanged.
fn proxy_url_for_preview(url: &str) -> String {
    if let Some(rest) = url.strip_prefix("socks5://") {
        format!("socks5h://{rest}")
    } else if let Some(rest) = url.strip_prefix("socks4://") {
        format!("socks4a://{rest}")
    } else {
        url.to_owned()
    }
}

fn client(url: &reqwest::Url) -> Option<reqwest::Client> {
    crate::proxy::https_ready();
    let mut builder = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() > MAX_REDIRECTS || !literal_host_allowed(attempt.url()) {
                attempt.stop()
            } else {
                attempt.follow()
            }
        }))
        .no_proxy();
    let proxied = if let Some(proxy) = crate::proxy::from_settings() {
        builder = builder.proxy(reqwest::Proxy::all(proxy_url_for_preview(proxy.url())).ok()?);
        true
    } else if let Some(proxy) = url.host_str().and_then(crate::proxy::from_env) {
        builder = builder.proxy(reqwest::Proxy::all(proxy_url_for_preview(proxy.url())).ok()?);
        true
    } else {
        false
    };
    if !proxied {
        builder = builder.dns_resolver(Arc::new(GuardedResolver));
    }
    builder.build().ok()
}

/// Read the page at `url` and, if it describes itself, its picture. Only the
/// linked site is contacted. Gives `None` on any failure or when the page says
/// nothing; nothing about the link is logged.
pub(super) async fn fetch(url: String) -> Option<ComposedPreview> {
    fetch_inner(url, tokio::time::Instant::now() + TOTAL_TIME).await
}

/// Every wait is bounded by `deadline`; a head cut short by it is still read.
async fn fetch_inner(url: String, deadline: tokio::time::Instant) -> Option<ComposedPreview> {
    // The preview names the address that was asked for, not where it led.
    let requested = crate::safety::preview_url(&url)?;
    let parsed = reqwest::Url::parse(&requested).ok()?;
    if !literal_host_allowed(&parsed) {
        return None;
    }
    let client = client(&parsed)?;
    preview_from(&client, requested, parsed, deadline).await
}

/// X sends just the title "X" to the usual request. It includes the post's
/// Open Graph tags when the user agent starts with "WhatsApp/".
/// Keep ZapFast's identity and specify WhatsApp compatibility for posts only.
fn page_user_agent(url: &reqwest::Url) -> &'static str {
    if !matches!(
        url.host_str(),
        Some(
            "x.com"
                | "www.x.com"
                | "mobile.x.com"
                | "twitter.com"
                | "www.twitter.com"
                | "mobile.twitter.com"
        )
    ) {
        return USER_AGENT;
    }
    // /<handle>/status/<id>, /i/status/<id> and /i/web/status/<id>.
    // A link to a particular photo or video can continue past the id.
    let path = url.path().trim_start_matches('/');
    let Some((author, rest)) = path.split_once("/status/") else {
        return USER_AGENT;
    };
    let id = rest.split('/').next().unwrap_or_default();
    if (author == "i/web" || (!author.is_empty() && !author.contains('/')))
        && !id.is_empty()
        && id.bytes().all(|b| b.is_ascii_digit())
    {
        concat!("WhatsApp/compatible ZapFast/", env!("CARGO_PKG_VERSION"))
    } else {
        USER_AGENT
    }
}

/// The preview from an address that passed the checks above. Tests run it
/// against a page on this machine, which `fetch_inner` would refuse.
async fn preview_from(
    client: &reqwest::Client,
    requested: String,
    parsed: reqwest::Url,
    deadline: tokio::time::Instant,
) -> Option<ComposedPreview> {
    // Reading stops early enough to leave parsing its time before `deadline`,
    // so a head cut short by the time still gives its title.
    let read_by = deadline.checked_sub(PARSE_TIME).unwrap_or(deadline);
    let agent = page_user_agent(&parsed);
    let request = client
        .get(parsed)
        .header(reqwest::header::USER_AGENT, agent);
    let response = tokio::time::timeout_at(read_by, request.send())
        .await
        .ok()?
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let is_html = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .trim_start()
                .to_ascii_lowercase()
                .starts_with("text/html")
        });
    if !is_html {
        return None;
    }
    let base = response.url().clone();
    let bytes = read_head(response, read_by).await;
    // Parsing a large page is CPU work no timeout or abort can interrupt, so it
    // runs on its own thread and is waited for only until `deadline`.
    let parse =
        tokio::task::spawn_blocking(move || parse_page(&String::from_utf8_lossy(&bytes), &base));
    let meta = tokio::time::timeout_at(deadline, parse).await.ok()?.ok()?;
    if meta.title.is_none() && meta.description.is_none() && meta.image.is_none() {
        return None;
    }

    // A head that took all the time leaves none for its picture.
    let thumbnail = match meta.image.as_deref() {
        Some(image) if tokio::time::Instant::now() < deadline => {
            tokio::time::timeout_at(deadline, fetch_image(client, image))
                .await
                .ok()
                .flatten()
        }
        _ => None,
    };
    Some(ComposedPreview {
        preview: LinkPreview {
            url: requested,
            title: meta.title,
            description: meta.description,
        },
        thumbnail,
    })
}

async fn fetch_image(client: &reqwest::Client, url: &str) -> Option<Vec<u8>> {
    let url = reqwest::Url::parse(url).ok()?;
    // A literal address skips the resolver, so check it here.
    if !literal_host_allowed(&url) {
        return None;
    }
    let response = client.get(url).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let (bytes, truncated) = read_body(response, MAX_IMAGE).await?;
    if truncated {
        return None;
    }
    tokio::task::spawn_blocking(move || thumbnail(&bytes))
        .await
        .ok()
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;

    /// Every `&` here looks for a `;` that never comes; the look is bounded,
    /// so the page decodes in linear time.
    #[test]
    fn decode_of_a_page_of_ampersands_is_linear() {
        let text = "&".repeat(512 * 1024);
        assert_eq!(decode(&text), text);
        let wide = "&é".repeat(1024);
        assert_eq!(decode(&wide), wide);
    }

    #[test]
    fn the_head_end_is_found_across_chunks() {
        let first = b"<head><title>t</title></HE".to_vec();
        assert_eq!(head_end_after(&first, 0), None);
        let mut both = first.clone();
        both.extend_from_slice(b"AD><p>");
        assert_eq!(head_end_after(&both, first.len()), Some(22));
        assert_eq!(head_end_after(b"<head></head>", 0), Some(6));
        assert_eq!(head_end_after(b"<title>t</title><BODY>", 0), Some(16));
        assert_eq!(
            head_end_after(b"<head><meta name=\"a\" content=\"b\">", 0),
            None
        );
    }

    /// A page served on this machine: `sent`, under a length of `length`
    /// bytes. A length past `sent` leaves the page stalled after it.
    async fn local_page(sent: String, length: usize) -> reqwest::Url {
        serve(sent, length, false).await
    }

    /// `local_page`, but the connection closes after `sent`, short of `length`.
    async fn broken_page(sent: String, length: usize) -> reqwest::Url {
        serve(sent, length, true).await
    }

    async fn serve(sent: String, length: usize, close: bool) -> reqwest::Url {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            // Read the whole request first: closing on an unread one resets the
            // connection before the client has its answer.
            let mut request = Vec::new();
            let mut buffer = [0u8; 1024];
            while !request.windows(4).any(|found| found == b"\r\n\r\n") {
                let read = socket.read(&mut buffer).await.unwrap();
                if read == 0 {
                    return;
                }
                request.extend_from_slice(&buffer[..read]);
            }
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {length}\r\n\r\n"
            );
            socket.write_all(head.as_bytes()).await.unwrap();
            // The reader may stop before the end; that is not this server's failure.
            let _ = socket.write_all(sent.as_bytes()).await;
            if !close {
                std::future::pending::<()>().await;
            }
        });
        reqwest::Url::parse(&format!("http://{address}/")).unwrap()
    }

    /// A client that reaches the pages served on this machine.
    fn test_client() -> reqwest::Client {
        crate::proxy::https_ready();
        reqwest::Client::new()
    }

    async fn read_url(url: reqwest::Url, wait: Duration) -> String {
        let response = test_client().get(url).send().await.unwrap();
        let body = read_head(response, tokio::time::Instant::now() + wait).await;
        String::from_utf8(body).unwrap()
    }

    async fn read_local(sent: String, length: usize, wait: Duration) -> String {
        read_url(local_page(sent, length).await, wait).await
    }

    /// A connection that breaks off mid-head keeps the whole tags that came.
    #[tokio::test]
    async fn a_head_cut_short_by_a_failed_read_is_still_read() {
        let url = broken_page(STALLED.to_owned(), 100_000).await;
        let html = read_url(url, Duration::from_secs(5)).await;
        assert!(html.ends_with("content=\"Slow\">"), "{html}");
        let meta = parse_page(&html, &base());
        assert_eq!(meta.title.as_deref(), Some("Slow"));
        assert_eq!(meta.description, None);
    }

    /// How long the tests read a page that stalls. Its first bytes must arrive
    /// within it, which took over 300 ms on a busy machine.
    const STALL_TIME: Duration = Duration::from_secs(2);

    const STALLED: &str = "<html><head><meta property=\"og:title\" content=\"Slow\">\
        <meta property=\"og:description\" content=\"Half a desc";

    #[tokio::test]
    async fn a_head_cut_short_by_the_deadline_is_still_read() {
        let html = read_local(STALLED.to_owned(), 100_000, STALL_TIME).await;
        assert!(html.ends_with("content=\"Slow\">"), "{html}");
        let meta = parse_page(&html, &base());
        assert_eq!(meta.title.as_deref(), Some("Slow"));
        assert_eq!(meta.description, None);
    }

    /// Through the whole preview, a stalled page still gives its title by its
    /// deadline. Its picture is on this machine, which `fetch_image` refuses
    /// without contacting it, so no public network is needed.
    #[tokio::test]
    async fn a_stalled_page_still_gives_a_preview() {
        let sent = format!(
            "<html><head><meta property=\"og:image\" content=\"http://127.0.0.1/v.jpg\">{STALLED}"
        );
        let url = local_page(sent, 100_000).await;
        // Reading stops `PARSE_TIME` before this, `STALL_TIME` from now.
        let deadline = tokio::time::Instant::now() + PARSE_TIME + STALL_TIME;
        let preview = preview_from(&test_client(), url.to_string(), url.clone(), deadline)
            .await
            .expect("a preview from what came");
        // `timeout_at` returns once its deadline has passed, so allow the
        // scheduler a moment past it.
        assert!(
            tokio::time::Instant::now() <= deadline + Duration::from_millis(100),
            "parsed within the time"
        );
        assert_eq!(preview.preview.url, url.to_string());
        assert_eq!(preview.preview.title.as_deref(), Some("Slow"));
        assert_eq!(preview.preview.description, None);
        assert_eq!(preview.thumbnail, None);
    }

    /// YouTube's tags start about 760 KiB into the page; a head like that is
    /// read whole, and the read stops where it ends.
    #[tokio::test]
    async fn a_head_as_long_as_youtubes_is_read_whole() {
        let sent = format!(
            "<html><head><script>{}</script>\
             <meta property=\"og:title\" content=\"A video\">\
             <meta property=\"og:image\" content=\"https://i.example.com/v.jpg\">\
             </head><body>{}",
            "x".repeat(800 * 1024),
            "y".repeat(64 * 1024)
        );
        // The rest of the page is never sent, so only a read that stops at the
        // head's end returns before its far deadline; socket buffering cannot
        // make bytes that were never written arrive.
        let length = sent.len() + MAX_PAGE;
        let html = tokio::time::timeout(
            Duration::from_secs(10),
            read_local(sent, length, Duration::from_secs(60)),
        )
        .await
        .expect("the read stopped at the head's end, not waiting for the rest");
        assert!(html.ends_with("content=\"https://i.example.com/v.jpg\">"));
        let meta = parse_page(&html, &base());
        assert_eq!(meta.title.as_deref(), Some("A video"));
        assert_eq!(meta.image.as_deref(), Some("https://i.example.com/v.jpg"));
    }

    /// A head with no end is cut at the cap, back to its last whole tag, even
    /// when the cap falls inside a quoted value holding a `>`.
    #[tokio::test]
    async fn the_cap_keeps_only_whole_tags() {
        let sent = format!(
            "<head><meta property=\"og:title\" content=\"Kept\">\
             <meta property=\"og:description\" content=\"Tom > {}",
            "x".repeat(MAX_PAGE)
        );
        let length = sent.len() + 1000;
        let html = read_local(sent, length, Duration::from_secs(5)).await;
        assert!(html.ends_with("content=\"Kept\">"), "{}", html.len());
        let meta = parse_page(&html, &base());
        assert_eq!(meta.title.as_deref(), Some("Kept"));
        assert_eq!(meta.description, None);
    }

    #[test]
    fn whole_tags_end_ignores_a_quoted_close() {
        fn end(html: &str) -> &str {
            &html[..whole_tags_end(html.as_bytes())]
        }
        assert_eq!(end("<a><meta content=\"Tom > Jer"), "<a>");
        assert_eq!(end("<a><meta content='Tom > Jer"), "<a>");
        assert_eq!(end("<title>Tom > Jer"), "<title>");
        assert_eq!(end("<meta content=it's><b"), "<meta content=it's>");
        assert_eq!(end("<meta content = \"a>b\">x"), "<meta content = \"a>b\">");
        assert_eq!(end("no tags"), "");
    }

    #[test]
    fn whole_tags_end_reads_script_text_as_text() {
        fn end(html: &str) -> &str {
            &html[..whole_tags_end(html.as_bytes())]
        }
        // In script, `<b` and an escaped quote would open a value that never closes.
        let page = "<script>if (a<b) c = 'it\\'s';</script>\
                    <meta content=\"ok\"><meta content=\"cut";
        assert_eq!(
            end(page),
            &page[..page.find("<meta content=\"cut").unwrap()]
        );
        assert_eq!(
            end("<SCRIPT type=\"x\">a<b='</Script><a><b"),
            "<SCRIPT type=\"x\">a<b='</Script><a>"
        );
        assert_eq!(end("<script>a<b='<meta>"), "<script>");
        assert_eq!(
            end("<script>a</scripture><b c='</script><meta>"),
            "<script>a</scripture><b c='</script><meta>"
        );
        assert_eq!(end("<scripts><a x='>"), "<scripts>");
        assert_eq!(end("<script>a</script ><b c='"), "<script>a</script >");
    }

    #[test]
    fn whole_tags_end_reads_style_and_title_text_as_text() {
        fn end(html: &str) -> &str {
            &html[..whole_tags_end(html.as_bytes())]
        }
        let page = "<style>a[href='x</style><meta content=\"ok\"><meta content=\"cut";
        assert_eq!(
            end(page),
            &page[..page.find("<meta content=\"cut").unwrap()]
        );
        assert_eq!(
            end("<STYLE>a<b='</Style ><a><b"),
            "<STYLE>a<b='</Style ><a>"
        );
        assert_eq!(
            end("<title>a<b c='</title><a><b"),
            "<title>a<b c='</title><a>"
        );
        assert_eq!(end("<styles><a x='>"), "<styles>");
    }

    /// A page that simply ends mid-tag loses only that tag; the text of a title
    /// it never closed stays for the title.
    #[tokio::test]
    async fn a_page_that_ends_keeps_all_but_an_unfinished_tag() {
        let read_whole = |sent: &str| {
            let sent = sent.to_owned();
            async move {
                let length = sent.len();
                read_local(sent, length, Duration::from_secs(5)).await
            }
        };
        let html = read_whole(
            "<head><meta property=\"og:title\" content=\"Kept\">\
             <meta property=\"og:description\" content=\"Partial",
        )
        .await;
        assert!(html.ends_with("content=\"Kept\">"), "{html}");
        let meta = parse_page(&html, &base());
        assert_eq!(meta.title.as_deref(), Some("Kept"));
        assert_eq!(meta.description, None);

        // A quote in a comment opens no value, so the tags after it stay.
        let page = "<head><!-- set x='1 here --><meta property=\"og:title\" content=\"Kept\">";
        let html = read_whole(page).await;
        assert_eq!(html, page);
        let meta = parse_page(&html, &base());
        assert_eq!(meta.title.as_deref(), Some("Kept"));

        let html = read_whole("<head><title>Fast > slow, a<b").await;
        assert_eq!(html, "<head><title>Fast > slow, a<b");
        let meta = parse_page(&html, &base());
        assert_eq!(meta.title.as_deref(), Some("Fast > slow, a<b"));
    }

    #[test]
    fn common_named_entities_decode() {
        assert_eq!(
            decode("Caf&eacute; &ndash; M&Uuml;ller&hellip; &copy; 2026 &Auml; &auml;"),
            "Caf\u{e9} \u{2013} M\u{dc}ller\u{2026} \u{a9} 2026 \u{c4} \u{e4}"
        );
        assert_eq!(decode("&nosuch; &AMP;"), "&nosuch; &AMP;");
    }

    #[test]
    fn socks_proxies_resolve_names_remotely() {
        assert_eq!(
            proxy_url_for_preview("socks5://u:p@127.0.0.1:1080"),
            "socks5h://u:p@127.0.0.1:1080"
        );
        assert_eq!(
            proxy_url_for_preview("socks4://127.0.0.1:1080"),
            "socks4a://127.0.0.1:1080"
        );
        for kept in ["socks5h://u:p@h:1", "socks4a://h:1", "http://u:p@h:8080"] {
            assert_eq!(proxy_url_for_preview(kept), kept);
        }
    }

    #[test]
    fn only_tweet_pages_request_a_whatsapp_preview() {
        let agent = |url: &str| page_user_agent(&reqwest::Url::parse(url).unwrap());
        for url in [
            "https://x.com/example/status/20?s=20",
            "https://twitter.com/example/status/20",
            "https://www.x.com/i/web/status/20",
            "https://mobile.twitter.com/i/status/20/photo/1",
        ] {
            assert_eq!(
                agent(url),
                format!("WhatsApp/compatible {USER_AGENT}"),
                "{url}"
            );
        }
        for url in [
            "https://x.com/example",
            "https://x.com/example/status/",
            "https://x.com/example/status/20abc",
            "https://x.com.example.org/example/status/20",
            "https://example.org/?url=https://x.com/example/status/20",
        ] {
            assert_eq!(agent(url), USER_AGENT, "{url}");
        }
    }

    fn base() -> reqwest::Url {
        reqwest::Url::parse("https://ex.com/a/b").unwrap()
    }

    #[test]
    fn parses_open_graph_first() {
        let html = r#"<html><head>
            <title>Tag title</title>
            <meta name="twitter:title" content="Twitter title">
            <meta name="description" content="Plain description">
            <meta name="twitter:description" content="Twitter description">
            <meta name="twitter:image" content="/twitter.png">
            <meta property="og:title" content="OG title">
            <meta property="og:description" content="OG description">
            <meta property="og:image" content="/og.png">
            </head><body></body></html>"#;
        let meta = parse_page(html, &base());
        assert_eq!(meta.title.as_deref(), Some("OG title"));
        assert_eq!(meta.description.as_deref(), Some("OG description"));
        assert_eq!(meta.image.as_deref(), Some("https://ex.com/og.png"));

        let html = r#"<head><title>Tag title</title>
            <meta name="twitter:title" content="Twitter title">
            <meta name="description" content="Plain description">
            <meta name="twitter:description" content="Twitter description">
            <meta name="twitter:image" content="/twitter.png"></head>"#;
        let meta = parse_page(html, &base());
        assert_eq!(meta.title.as_deref(), Some("Twitter title"));
        assert_eq!(meta.description.as_deref(), Some("Twitter description"));
        assert_eq!(meta.image.as_deref(), Some("https://ex.com/twitter.png"));

        let html = r#"<head><meta name="description" content="Plain description"></head>"#;
        let meta = parse_page(html, &base());
        assert_eq!(meta.description.as_deref(), Some("Plain description"));
    }

    #[test]
    fn falls_back_to_title_tag() {
        let meta = parse_page("<TITLE> Hello &amp; welcome </TITLE>", &base());
        assert_eq!(meta.title.as_deref(), Some("Hello & welcome"));
    }

    #[test]
    fn preview_title_skips_markup_in_page_text() {
        for before in [
            "<script>// Set the <title> below before the page loads.\n</script>",
            "<STYLE>/* <title> */</style>",
            "<!-- <title> -->",
            r#"<link data-example="<title>">"#,
        ] {
            let html = format!("{before}<title>News &amp; events</title>");
            let meta = parse_page(&html, &base());
            assert_eq!(meta.title.as_deref(), Some("News & events"), "{before}");
        }
    }

    #[test]
    fn preview_metadata_skips_markup_in_page_text() {
        let html = r#"<script type="text/javascript">
            const example = '<meta property="og:title" content="Sample">';
            </script>
            <!-- <meta property="og:image" content="/hidden.png"> -->
            <style>/* <meta name="description" content="Sample"> */</style>
            <meta name="twitter:title" content="News">"#;
        let meta = parse_page(html, &base());
        assert_eq!(meta.title.as_deref(), Some("News"));
        assert_eq!(meta.description, None);
        assert_eq!(meta.image, None);
    }

    #[test]
    fn tolerates_attribute_order_and_quotes() {
        let meta = parse_page(
            r#"<META content='A &#39;b&#39;' property="og:title">"#,
            &base(),
        );
        assert_eq!(meta.title.as_deref(), Some("A 'b'"));
        let meta = parse_page("<meta property=og:title content=Plain/>", &base());
        assert_eq!(meta.title.as_deref(), Some("Plain"));
        let meta = parse_page(
            r#"<meta property="og:title" content="x &#x41; &lt;">"#,
            &base(),
        );
        assert_eq!(meta.title.as_deref(), Some("x A <"));
        let meta = parse_page(
            r#"<meta property="og:title" content="a&#0;b&#7;c&#x1b;d">"#,
            &base(),
        );
        assert_eq!(meta.title.as_deref(), Some("abcd"));
    }

    #[test]
    fn stops_at_the_body() {
        let html = r#"<head></head><body><meta property="og:title" content="late">"#;
        assert_eq!(parse_page(html, &base()).title, None);
    }

    #[test]
    fn collapses_whitespace_and_caps_length() {
        let html = format!(
            "<title>a\n\t  b</title><meta name=description content=\"{}\">",
            "é".repeat(700)
        );
        let meta = parse_page(&html, &base());
        assert_eq!(meta.title.as_deref(), Some("a b"));
        assert_eq!(meta.description.unwrap().chars().count(), 600);
        let html = format!("<title>{}</title>", "x".repeat(400));
        assert_eq!(
            parse_page(&html, &base()).title.unwrap().chars().count(),
            300
        );
    }

    #[test]
    fn resolves_relative_image() {
        let meta = parse_page(r#"<meta property="og:image" content="/img.png">"#, &base());
        assert_eq!(meta.image.as_deref(), Some("https://ex.com/img.png"));
        let meta = parse_page(
            r#"<meta property="og:image" content="javascript:x">"#,
            &base(),
        );
        assert_eq!(meta.image, None);
    }

    #[test]
    fn empty_values_are_none() {
        let meta = parse_page(r#"<meta property="og:title" content="">"#, &base());
        assert_eq!(meta.title, None);
        assert_eq!(meta.description, None);
        assert_eq!(meta.image, None);
    }

    #[test]
    fn survives_junk() {
        let mut html = "<".repeat(1 << 20);
        assert_eq!(parse_page(&html, &base()), PageMeta::default());
        let mut state = 0x2545_f491_4f6c_dd1du64;
        html.clear();
        while html.len() < 1 << 20 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            html.push(char::from_u32((state % 0x3000) as u32).unwrap_or('<'));
            if state.is_multiple_of(7) {
                html.push_str("<meta ");
            }
        }
        let meta = parse_page(&html, &base());
        assert_eq!(meta, PageMeta::default());
    }

    #[test]
    fn local_ips() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.74",
            "169.254.1.1",
            "0.0.0.0",
            "0.0.0.1",
            "0.1.2.3",
            "0.255.255.255",
            "::ffff:0.1.2.3",
            "::1",
            "fc00::1",
            "fe80::1",
            "::ffff:192.168.0.1",
            "100.64.0.1",
            "255.255.255.255",
            "224.0.0.1",
            "239.255.255.250",
            "240.0.0.1",
            "192.0.0.8",
            "198.18.0.1",
            "198.19.255.255",
            "ff02::1",
            "fec0::1",
            "::192.168.0.1",
            "::8.8.8.8",
            "64:ff9b::c0a8:101",
            "64:ff9b::7f00:1",
            "2002:c0a8:101::1",
            "2002:7f00:1::",
        ] {
            assert!(is_local_ip(ip.parse::<IpAddr>().unwrap()), "{ip}");
        }
        for ip in [
            "1.1.1.1",
            "2606:4700::1111",
            "100.128.0.1",
            "198.20.0.1",
            "192.0.1.1",
            "64:ff9b::808:808",
            "2002:808:808::1",
        ] {
            assert!(!is_local_ip(ip.parse::<IpAddr>().unwrap()), "{ip}");
        }
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 128])
        });
        let mut out = std::io::Cursor::new(Vec::new());
        image.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn decoded(jpeg: &[u8]) -> (image::ImageFormat, u32, u32) {
        let format = image::guess_format(jpeg).unwrap();
        let image = image::load_from_memory(jpeg).unwrap();
        (format, image.width(), image.height())
    }

    #[test]
    fn thumbnail_shrinks_to_300() {
        let out = thumbnail(&png(1200, 600)).unwrap();
        assert_eq!(decoded(&out), (image::ImageFormat::Jpeg, 300, 150));
    }

    #[test]
    fn thumbnail_keeps_small() {
        let out = thumbnail(&png(200, 100)).unwrap();
        assert_eq!(decoded(&out), (image::ImageFormat::Jpeg, 200, 100));
    }

    #[test]
    fn thumbnail_lays_transparency_on_white() {
        let clear = image::RgbaImage::from_pixel(100, 100, image::Rgba([0, 0, 0, 0]));
        let mut png = std::io::Cursor::new(Vec::new());
        clear.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let out = thumbnail(png.get_ref()).unwrap();
        let pixel = image::load_from_memory(&out).unwrap().to_rgb8()[(50, 50)];
        assert!(pixel.0.iter().all(|&c| c > 240), "{pixel:?}");
    }

    #[test]
    fn thumbnail_rejects_garbage_and_pixels() {
        assert_eq!(thumbnail(b"not an image"), None);
        assert_eq!(thumbnail(&png(1, 1)), None);
        assert_eq!(thumbnail(&png(15, 400)), None);
    }

    /// The CRC-32 a PNG chunk carries over its type and data.
    fn crc32(bytes: &[u8]) -> u32 {
        !bytes.iter().fold(!0u32, |mut crc, &byte| {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(crc & 1));
            }
            crc
        })
    }

    /// `png` with its header claiming another size, and a valid CRC.
    fn png_claiming(png: &[u8], width: u32, height: u32) -> Vec<u8> {
        let mut out = png.to_vec();
        out[16..20].copy_from_slice(&width.to_be_bytes());
        out[20..24].copy_from_slice(&height.to_be_bytes());
        let crc = crc32(&out[12..29]);
        out[29..33].copy_from_slice(&crc.to_be_bytes());
        out
    }

    #[test]
    fn thumbnail_refuses_huge_claims_before_decoding() {
        let started = std::time::Instant::now();
        let small = png(100, 100);
        assert_eq!(thumbnail(&png_claiming(&small, 60000, 60000)), None);
        // A real picture over the cap is refused too.
        assert_eq!(thumbnail(&png(8193, 20)), None);
        assert_eq!(thumbnail(&png(20, 8193)), None);
        assert!(thumbnail(&png(8192, 20)).is_some());
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    #[tokio::test]
    async fn fetch_refuses_local_without_network() {
        for url in ["http://127.0.0.1:9/", "http://printer.local/"] {
            let result =
                tokio::time::timeout(std::time::Duration::from_millis(100), fetch(url.into()))
                    .await
                    .expect("refused before any connection");
            assert!(result.is_none(), "{url}");
        }
    }

    #[tokio::test]
    async fn resolver_refuses_localhost() {
        use reqwest::dns::Resolve;
        let result = GuardedResolver.resolve("localhost".parse().unwrap()).await;
        assert!(result.is_err());
    }

    #[test]
    fn local_names() {
        for name in ["localhost", "LOCALHOST.", "a.localhost", "printer.local"] {
            assert!(is_local_name(name), "{name}");
        }
        for name in ["example.com", "localhost.example.com"] {
            assert!(!is_local_name(name), "{name}");
        }
    }

    #[test]
    fn literal_hosts() {
        let allowed = |url: &str| literal_host_allowed(&reqwest::Url::parse(url).unwrap());
        assert!(!allowed("http://192.168.1.1/"));
        assert!(!allowed("https://[::1]/"));
        assert!(!allowed("https://localhost/"));
        assert!(!allowed("ftp://ex.com/"));
        assert!(allowed("https://ex.com/"));
    }
}

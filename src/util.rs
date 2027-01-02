//! Small formatting helpers shared by the views.

use jiff::civil::Date;
use jiff::{Timestamp, ZonedDateTime};

use crate::i18n::Locale;

/// Normalizes supported formatting without changing an international recipient.
/// Accepts 7 to 15 ASCII digits, an optional leading plus, and balanced brackets.
pub fn international_phone(input: &str) -> Option<String> {
    let (_, digits) = phone_digits(input)?;
    ((7..=15).contains(&digits.len()) && !digits.starts_with('0')).then_some(digits)
}

/// The digits of a typed or clicked number and whether it began with a plus.
/// A plus, spaces, hyphens and one pair of brackets are formatting; anything
/// else (an extension, a letter) would change the number, so it is refused.
fn phone_digits(input: &str) -> Option<(bool, String)> {
    let input = input.trim();
    let plus = input.starts_with('+');
    let input = input.strip_prefix('+').unwrap_or(input);
    let mut digits = String::new();
    let mut bracket = false;
    for character in input.chars() {
        match character {
            '0'..='9' => digits.push(character),
            ' ' | '-' => {}
            '(' if !bracket => bracket = true,
            ')' if bracket => bracket = false,
            _ => return None,
        }
    }
    (!bracket).then_some((plus, digits))
}

/// Like [`international_phone`], but reads a number without `+` or `00` as
/// someone in `home` (the account's own region, from [`home_region`]) would
/// dial it, using libphonenumber's metadata:
///
/// - a number with `+` or `00` is international, as typed;
/// - otherwise it is read both as international digits and as a number
///   dialled in `home`, and the one libphonenumber finds valid wins;
/// - when both are valid, the home reading wins if the number starts with the
///   region's trunk prefix (`0` in France, `8` in Russia), or if only it can
///   be a mobile number, which a WhatsApp account almost always is; otherwise
///   the digits stay international, as they always were;
/// - when neither is valid, the digits are taken as international if
///   [`international_phone`] accepts them, as before.
///
/// Italian landlines keep their leading `0`, which is part of the number.
pub fn international_phone_with_default(
    input: &str,
    home: Option<phonenumber::country::Id>,
) -> Option<String> {
    let (plus, digits) = phone_digits(input)?;
    if plus {
        return international_phone(input);
    }
    if let Some(rest) = digits.strip_prefix("00") {
        return international_phone(rest);
    }
    let Some(home) = home else {
        return international_phone(&digits);
    };
    let valid = |number: phonenumber::PhoneNumber| {
        phonenumber::is_valid(&number).then(|| {
            let mut out = number.country().code().to_string();
            out.push_str(&number.national().to_string());
            (out, number)
        })
    };
    let abroad = phonenumber::parse(None, format!("+{digits}"))
        .ok()
        .and_then(valid);
    let local = phonenumber::parse(Some(home), &digits).ok().and_then(valid);
    let chosen = match (abroad, local) {
        (Some((abroad, _)), None) => abroad,
        (None, Some((local, _))) => local,
        (Some((abroad, abroad_number)), Some((local, local_number))) => {
            let trunk = phonenumber::metadata::DATABASE
                .by_id(home.as_ref())
                .and_then(phonenumber::Metadata::national_prefix)
                .is_some_and(|prefix| digits.starts_with(prefix));
            let mobile = |number: &phonenumber::PhoneNumber| {
                matches!(
                    number.number_type(&phonenumber::metadata::DATABASE),
                    phonenumber::Type::Mobile | phonenumber::Type::FixedLineOrMobile
                )
            };
            if trunk || (mobile(&local_number) && !mobile(&abroad_number)) {
                local
            } else {
                abroad
            }
        }
        (None, None) => digits,
    };
    international_phone(&chosen)
}

/// The region of an account's own number (its digits, without `+`), whose
/// dialling conventions [`international_phone_with_default`] applies. A
/// number libphonenumber cannot place falls back to the main region of its
/// country code (the United States for `1`).
pub fn home_region(account: &str) -> Option<phonenumber::country::Id> {
    let number = phonenumber::parse(None, format!("+{account}")).ok()?;
    number.country().id().or_else(|| {
        let regions = phonenumber::metadata::DATABASE.by_code(&number.country().code())?;
        let main = regions
            .iter()
            .find(|region| region.is_main_country_for_code())
            .or(regions.first())?;
        main.id().parse().ok()
    })
}

/// File-loader identifier for a native path. egui requires a slash after
/// `file://` on Windows or it interprets a drive path as a UNC hostname.
/// Keep native characters: egui's loader does not percent-decode URLs.
pub fn image_uri(path: &std::path::Path) -> String {
    image_uri_for_platform(&path.to_string_lossy(), cfg!(windows))
}

fn image_uri_for_platform(path: &str, windows: bool) -> String {
    format!("file://{}{path}", if windows { "/" } else { "" })
}

/// The local time zone.
fn zone() -> jiff::tz::TimeZone {
    #[cfg(test)]
    if let Some(clock) = fixed_clock::get() {
        return clock.zone;
    }
    jiff::tz::TimeZone::system()
}

/// Converts a Unix timestamp to local time.
fn zoned(unix_seconds: i64) -> Option<ZonedDateTime> {
    let timestamp = Timestamp::from_second(unix_seconds).ok()?;
    Some(timestamp.to_zoned_datetime(zone()))
}

/// Today's local date.
pub fn today() -> Date {
    #[cfg(test)]
    if let Some(when) = fixed_clock::get().and_then(|clock| zoned(clock.now)) {
        return when.date();
    }
    ZonedDateTime::now().date()
}

/// Whether the system shows times on a 12-hour clock. Read once per run.
pub fn twelve_hour_clock() -> bool {
    #[cfg(test)]
    if let Some(clock) = fixed_clock::get() {
        return clock.twelve_hour;
    }
    static TWELVE_HOUR: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *TWELVE_HOUR.get_or_init(clock_preference::twelve_hour)
}

/// Whether a time pattern uses a 12-hour hour field. Windows patterns spell
/// it `h`, ICU patterns `h` or `K`, and C formats `%I`, `%l`, or `%r`.
fn pattern_is_twelve_hour(pattern: &str) -> bool {
    if pattern.contains('%') {
        return ["%I", "%l", "%r", "%p"]
            .iter()
            .any(|field| pattern.contains(field));
    }
    // Skip quoted literals such as 'h' in "HH 'h' mm".
    let mut quoted = false;
    for character in pattern.chars() {
        match character {
            '\'' => quoted = !quoted,
            'h' | 'K' if !quoted => return true,
            _ => {}
        }
    }
    false
}

#[cfg(target_os = "linux")]
mod clock_preference {
    pub fn twelve_hour() -> bool {
        gnome().unwrap_or_else(locale)
    }

    /// GNOME keeps its own clock format, independent of the locale. It is
    /// read through the desktop portal, which works inside a Flatpak too.
    fn gnome() -> Option<bool> {
        if !fastframe_desktop::is_gnome() {
            return None;
        }
        clock_format(
            fastframe_desktop::setting("org.gnome.desktop.interface", "clock-format").as_deref(),
        )
    }

    /// Whether GNOME's `clock-format` names a 12-hour clock, or `None` for
    /// anything but its two values.
    pub(super) fn clock_format(value: Option<&str>) -> Option<bool> {
        match value? {
            "12h" => Some(true),
            "24h" => Some(false),
            _ => None,
        }
    }

    /// The time locale's own format, read without changing the process locale.
    fn locale() -> bool {
        // SAFETY: an empty name selects the environment's LC_TIME; the locale
        // is freed after its format string has been copied.
        unsafe {
            let locale = libc::newlocale(libc::LC_TIME_MASK, c"".as_ptr(), std::ptr::null_mut());
            if locale.is_null() {
                return false;
            }
            let format = libc::nl_langinfo_l(libc::T_FMT, locale);
            let twelve = !format.is_null()
                && super::pattern_is_twelve_hour(
                    &std::ffi::CStr::from_ptr(format).to_string_lossy(),
                );
            libc::freelocale(locale);
            twelve
        }
    }
}

#[cfg(target_os = "macos")]
mod clock_preference {
    use objc2_foundation::{NSDateFormatter, NSLocale, NSString};

    /// The "j" template asks for the locale's preferred hour, which follows
    /// the 24-hour switch in System Settings.
    pub fn twelve_hour() -> bool {
        let locale = NSLocale::currentLocale();
        NSDateFormatter::dateFormatFromTemplate_options_locale(
            &NSString::from_str("j"),
            0,
            Some(&locale),
        )
        .is_some_and(|pattern| super::pattern_is_twelve_hour(&pattern.to_string()))
    }
}

#[cfg(windows)]
mod clock_preference {
    use windows_sys::Win32::Globalization::{GetLocaleInfoEx, LOCALE_STIMEFORMAT};

    /// The user's time format from Region settings, such as "h:mm:ss tt".
    pub fn twelve_hour() -> bool {
        let mut buffer = [0u16; 80];
        // SAFETY: a null name means the user's default locale; the buffer
        // length is in UTF-16 units.
        let written = unsafe {
            GetLocaleInfoEx(
                std::ptr::null(),
                LOCALE_STIMEFORMAT,
                buffer.as_mut_ptr(),
                buffer.len() as i32,
            )
        };
        written > 0
            && super::pattern_is_twelve_hour(&String::from_utf16_lossy(
                &buffer[..written as usize - 1],
            ))
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod clock_preference {
    pub fn twelve_hour() -> bool {
        false
    }
}

/// Time of day on the system's clock, such as "14:05" or "2:05 PM".
fn hour_minute(when: &ZonedDateTime) -> String {
    time_of_day(when.hour(), when.minute(), twelve_hour_clock())
}

/// Formats an hour and minute of day as 24-hour "14:05" or 12-hour "2:05 PM".
fn time_of_day(hour: i8, minute: i8, twelve_hour: bool) -> String {
    if twelve_hour {
        let (hour, meridiem) = match hour {
            0 => (12, "AM"),
            1..=11 => (hour, "AM"),
            12 => (12, "PM"),
            _ => (hour - 12, "PM"),
        };
        format!("{hour}:{minute:02} {meridiem}")
    } else {
        format!("{hour:02}:{minute:02}")
    }
}

/// Local message time such as "14:05".
pub fn clock(unix_seconds: i64) -> String {
    zoned(unix_seconds)
        .map(|when| hour_minute(&when))
        .unwrap_or_default()
}

/// WhatsApp transcript timestamp such as `22:41, 8/18/2026`.
pub fn copy_stamp(unix_seconds: i64) -> String {
    zoned(unix_seconds)
        .map(|when| {
            format!(
                "{}:{:02}, {}/{}/{}",
                when.hour(),
                when.minute(),
                when.month(),
                when.day(),
                when.year()
            )
        })
        .unwrap_or_default()
}

/// The name Save as offers a file without one of its own: its kind and local
/// send time, after the names WhatsApp Web gives its downloads (#801), such as
/// `WhatsApp Audio 2026-08-06 at 20.07.49.ogg`. Always a 24-hour clock with
/// dots between the fields, so files of one kind sort by date and every file
/// system takes the name. The cached file lends its extension. A message
/// whose time history left unknown (filed as 0) gets none, rather than a
/// 1970 name.
pub fn saved_file_name(kind: &str, unix_seconds: i64, cached: &std::path::Path) -> Option<String> {
    if unix_seconds <= 0 {
        return None;
    }
    let stamp = zoned(unix_seconds)?.strftime("%Y-%m-%d at %H.%M.%S");
    Some(
        match cached.extension().and_then(|extension| extension.to_str()) {
            Some(extension) => format!("WhatsApp {kind} {stamp}.{extension}"),
            None => format!("WhatsApp {kind} {stamp}"),
        },
    )
}

/// Chat-row timestamp: time today, weekday this week, or date.
pub fn chat_stamp(locale: Locale, unix_seconds: i64) -> String {
    let Some(when) = zoned(unix_seconds) else {
        return String::new();
    };
    stamp_relative_to(locale, when.date(), today(), &when)
}

fn stamp_relative_to(locale: Locale, date: Date, today: Date, when: &ZonedDateTime) -> String {
    let days = today
        .since(date)
        .map(|span| span.get_days())
        .unwrap_or(i32::MAX);
    match days {
        0 => hour_minute(when),
        1 => crate::i18n::gettext(locale, "Yesterday").into_owned(),
        2..=6 => weekday_name(locale, date.weekday()),
        _ => short_date(locale, date),
    }
}

/// The first-name and last-name fields of the contact editor for a saved
/// `name`, given the first name saved with it.
///
/// Both may hold several words, so the name is never cut at a space: the
/// last name is what follows the saved first name. Without a first name to go
/// by (a profile name, a contact synced before first names were kept, or a
/// first name the full name does not start with) the whole name stays in the
/// first field, so saving it unchanged keeps it whole.
pub fn editor_names(name: &str, first: Option<&str>) -> (String, String) {
    let name = name.trim();
    if let Some(first) = first.map(str::trim).filter(|first| !first.is_empty())
        && let Some(rest) = name.strip_prefix(first)
        && (rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        return (first.to_owned(), rest.trim().to_owned());
    }
    (name.to_owned(), String::new())
}

/// Message-info timestamp with date and minute.
pub fn moment_stamp(locale: Locale, unix_seconds: i64) -> String {
    let Some(when) = zoned(unix_seconds) else {
        return String::new();
    };
    let time = hour_minute(&when);
    let days = today()
        .since(when.date())
        .map(|span| span.get_days())
        .unwrap_or(i32::MAX);
    match days {
        0 => time,
        1 => crate::i18n::gettext(locale, "Yesterday at {time}").replace("{time}", &time),
        2..=6 => crate::i18n::gettext(locale, "{weekday} at {time}")
            .replace(
                "{weekday}",
                &weekday_in_phrase(locale, when.date().weekday()),
            )
            .replace("{time}", &time),
        _ => crate::i18n::gettext(locale, "{date} at {time}")
            .replace("{date}", &short_date(locale, when.date()))
            .replace("{time}", &time),
    }
}

/// The chat info line for a chat's disappearing-message timer, as WhatsApp
/// words it: "Disappearing messages: 24 hours", "Disappearing messages: 7
/// days", "Disappearing messages: 90 days", and "Disappearing messages: Off"
/// for a timer WhatsApp turned off. A duration WhatsApp never offers falls
/// back to its seconds, so an unexpected value reads as the number it is
/// rather than as nothing.
///
/// `None` draws no line at all: nobody has told us this chat's timer, and
/// saying so would be a guess.
pub fn disappearing_line(locale: Locale, seconds: Option<u32>) -> Option<String> {
    let seconds = seconds?;
    let label = crate::i18n::gettext(locale, "Disappearing messages");
    Some(format!("{label}: {}", disappearing_value(locale, seconds)))
}

/// The duration alone, as WhatsApp words it: "Off", "24 hours", "7 days",
/// "90 days", or the raw seconds for a value WhatsApp never offers.
pub fn disappearing_value(locale: Locale, seconds: u32) -> String {
    use crate::i18n::gettext;
    match seconds {
        0 => gettext(locale, "Off").into_owned(),
        86_400 => gettext(locale, "24 hours").into_owned(),
        604_800 => gettext(locale, "7 days").into_owned(),
        7_776_000 => gettext(locale, "90 days").into_owned(),
        _ => format!("{seconds}s"),
    }
}

/// The conversation notice for a timer change, as WhatsApp words it. `name`
/// is the actor: the reader's own name is passed in as a translated "You".
pub fn disappearing_change(locale: Locale, name: &str, seconds: u32) -> String {
    use crate::i18n::gettext;
    if seconds == 0 {
        gettext(locale, "{name} turned off disappearing messages").replace("{name}", name)
    } else {
        crate::i18n::fill(
            &gettext(
                locale,
                "{name} changed the disappearing messages setting to {duration}",
            ),
            &[
                ("name", name),
                ("duration", &disappearing_value(locale, seconds)),
            ],
        )
    }
}

/// A contact's last-seen line as WhatsApp words it: "last seen today at
/// 14:05", "last seen yesterday at 14:05", a weekday within the week, and
/// only the date before that. The time follows the system's clock.
pub fn last_seen(locale: Locale, unix_seconds: i64) -> String {
    let Some(when) = zoned(unix_seconds) else {
        return String::new();
    };
    last_seen_relative_to(locale, today(), &when)
}

fn last_seen_relative_to(locale: Locale, today: Date, when: &ZonedDateTime) -> String {
    use crate::i18n::gettext;
    let date = when.date();
    let time = hour_minute(when);
    let days = today
        .since(date)
        .map(|span| span.get_days())
        .unwrap_or(i32::MAX);
    match days {
        // A clock slightly ahead of ours still means today.
        ..=0 => gettext(locale, "last seen today at {time}").replace("{time}", &time),
        1 => gettext(locale, "last seen yesterday at {time}").replace("{time}", &time),
        2..=6 => {
            let weekday = weekday_in_phrase(locale, date.weekday());
            // Mid-sentence, only English and German keep the capital.
            let weekday = match locale {
                Locale::English | Locale::German => weekday,
                _ => weekday.to_lowercase(),
            };
            gettext(locale, "last seen {weekday} at {time}")
                .replace("{weekday}", &weekday)
                .replace("{time}", &time)
        }
        _ => gettext(locale, "last seen {date}").replace("{date}", &short_date(locale, date)),
    }
}

/// Conversation day-separator label.
pub fn day_label(locale: Locale, unix_seconds: i64) -> String {
    let Some(when) = zoned(unix_seconds) else {
        return String::new();
    };
    let date = when.date();
    let today = today();
    let days = today
        .since(date)
        .map(|span| span.get_days())
        .unwrap_or(i32::MAX);
    match days {
        0 => crate::i18n::gettext(locale, "Today").into_owned(),
        1 => crate::i18n::gettext(locale, "Yesterday").into_owned(),
        2..=6 => weekday_name(locale, date.weekday()),
        _ => long_date(locale, date),
    }
}

/// Local calendar day used to group messages.
pub fn day_key(unix_seconds: i64) -> Option<Date> {
    zoned(unix_seconds).map(|when| when.date())
}

/// Unix-second half-open range for a local calendar day.
pub fn day_bounds(date: Date) -> Option<(i64, i64)> {
    day_bounds_in(date, &zone())
}

/// [`day_bounds`] in `zone`. A day starts at its first instant, so one whose
/// midnight a clock change skips starts when the clock resumes, and the
/// range is 23 or 25 hours long around a change.
fn day_bounds_in(date: Date, zone: &jiff::tz::TimeZone) -> Option<(i64, i64)> {
    let start = date
        .to_zoned_datetime(zone.clone())
        .ok()?
        .start_of_day()
        .ok()?;
    let end = date
        .tomorrow()
        .ok()?
        .to_zoned_datetime(zone.clone())
        .ok()?
        .start_of_day()
        .ok()?;
    Some((start.timestamp().as_second(), end.timestamp().as_second()))
}

fn weekday_name(locale: Locale, weekday: jiff::civil::Weekday) -> String {
    use crate::i18n::gettext;
    // Each literal sits in its own call so xgettext can extract it.
    match weekday {
        jiff::civil::Weekday::Monday => gettext(locale, "Monday"),
        jiff::civil::Weekday::Tuesday => gettext(locale, "Tuesday"),
        jiff::civil::Weekday::Wednesday => gettext(locale, "Wednesday"),
        jiff::civil::Weekday::Thursday => gettext(locale, "Thursday"),
        jiff::civil::Weekday::Friday => gettext(locale, "Friday"),
        jiff::civil::Weekday::Saturday => gettext(locale, "Saturday"),
        jiff::civil::Weekday::Sunday => gettext(locale, "Sunday"),
    }
    .into_owned()
}

/// A weekday inside a time phrase, "last seen Wednesday at 14:00". A language
/// that declines its names (Czech "ve středu") keeps the form in a message of
/// its own, preposition included; a catalog without it keeps [`weekday_name`].
fn weekday_in_phrase(locale: Locale, weekday: jiff::civil::Weekday) -> String {
    use crate::i18n::pgettext;
    let phrased = match weekday {
        jiff::civil::Weekday::Monday => pgettext(locale, "weekday in a phrase", "Monday"),
        jiff::civil::Weekday::Tuesday => pgettext(locale, "weekday in a phrase", "Tuesday"),
        jiff::civil::Weekday::Wednesday => pgettext(locale, "weekday in a phrase", "Wednesday"),
        jiff::civil::Weekday::Thursday => pgettext(locale, "weekday in a phrase", "Thursday"),
        jiff::civil::Weekday::Friday => pgettext(locale, "weekday in a phrase", "Friday"),
        jiff::civil::Weekday::Saturday => pgettext(locale, "weekday in a phrase", "Saturday"),
        jiff::civil::Weekday::Sunday => pgettext(locale, "weekday in a phrase", "Sunday"),
    };
    if phrased.as_ref() == weekday_name(Locale::English, weekday) {
        weekday_name(locale, weekday)
    } else {
        phrased.into_owned()
    }
}

fn month_name(locale: Locale, month: i8) -> String {
    use crate::i18n::gettext;
    match month {
        1 => gettext(locale, "January"),
        2 => gettext(locale, "February"),
        3 => gettext(locale, "March"),
        4 => gettext(locale, "April"),
        5 => gettext(locale, "May"),
        6 => gettext(locale, "June"),
        7 => gettext(locale, "July"),
        8 => gettext(locale, "August"),
        9 => gettext(locale, "September"),
        10 => gettext(locale, "October"),
        11 => gettext(locale, "November"),
        _ => gettext(locale, "December"),
    }
    .into_owned()
}

/// A month's name and year, for the day filter's header.
pub fn month_heading(locale: Locale, month: Date) -> String {
    format!("{} {}", month_name(locale, month.month()), month.year())
}

/// The two-letter weekday headings, Monday first, for the day filter's grid.
/// Taken by character, so a name that is not ASCII is not split mid-glyph.
pub fn weekday_headings(locale: Locale) -> [String; 7] {
    use jiff::civil::Weekday;
    [
        Weekday::Monday,
        Weekday::Tuesday,
        Weekday::Wednesday,
        Weekday::Thursday,
        Weekday::Friday,
        Weekday::Saturday,
        Weekday::Sunday,
    ]
    .map(|weekday| match locale {
        // Every Arabic weekday name starts with the article "ال", so its first
        // two letters would head all seven columns alike. Arabic calendars head
        // them with one letter of each name instead.
        Locale::Arabic => arabic_weekday_letter(weekday).to_owned(),
        _ => weekday_name(locale, weekday).chars().take(2).collect(),
    })
}

/// The one-letter heading Arabic calendars give a weekday.
fn arabic_weekday_letter(weekday: jiff::civil::Weekday) -> &'static str {
    use jiff::civil::Weekday;
    match weekday {
        Weekday::Sunday => "ح",
        Weekday::Monday => "ن",
        Weekday::Tuesday => "ث",
        Weekday::Wednesday => "ر",
        Weekday::Thursday => "خ",
        Weekday::Friday => "ج",
        Weekday::Saturday => "س",
    }
}

/// A month's name in a date, after the day's number: "23 September". A
/// language that declines its names keeps another form there, Polish
/// "23 września" for "wrzesień", so the form is a message of its own. A
/// catalog without it, or with one form for both uses, keeps [`month_name`].
fn month_in_date(locale: Locale, month: i8) -> String {
    use crate::i18n::pgettext;
    let dated = match month {
        1 => pgettext(locale, "month in a date", "January"),
        2 => pgettext(locale, "month in a date", "February"),
        3 => pgettext(locale, "month in a date", "March"),
        4 => pgettext(locale, "month in a date", "April"),
        5 => pgettext(locale, "month in a date", "May"),
        6 => pgettext(locale, "month in a date", "June"),
        7 => pgettext(locale, "month in a date", "July"),
        8 => pgettext(locale, "month in a date", "August"),
        9 => pgettext(locale, "month in a date", "September"),
        10 => pgettext(locale, "month in a date", "October"),
        11 => pgettext(locale, "month in a date", "November"),
        _ => pgettext(locale, "month in a date", "December"),
    };
    // An entry a catalog lacks or leaves empty is the English name, and
    // English has no catalog to name it by.
    if dated.as_ref() == month_name(Locale::English, month) {
        month_name(locale, month)
    } else {
        dated.into_owned()
    }
}

/// A day's number in a date. Czech writes it as an ordinal, "26. listopadu".
fn day_in_date(locale: Locale, date: Date) -> String {
    match locale {
        Locale::Czech => format!("{}.", date.day()),
        _ => date.day().to_string(),
    }
}

/// A date as "23 Sep 2026".
pub fn short_date(locale: Locale, date: Date) -> String {
    let month: String = match (locale, date.month()) {
        // "června" and "července" would both shorten to "čer".
        (Locale::Czech, 6) => "čvn".into(),
        (Locale::Czech, 7) => "čvc".into(),
        // Arabic does not shorten month names: the first three letters of one
        // are not an abbreviation a reader knows.
        (Locale::Arabic, month) => month_in_date(locale, month),
        _ => month_in_date(locale, date.month())
            .chars()
            .take(3)
            .collect(),
    };
    format!("{} {month} {}", day_in_date(locale, date), date.year())
}

/// A date with its weekday, as "Wednesday, 23 September 2026".
pub fn long_date(locale: Locale, date: Date) -> String {
    format!(
        "{}, {} {} {}",
        weekday_name(locale, date.weekday()),
        day_in_date(locale, date),
        month_in_date(locale, date.month()),
        date.year()
    )
}

/// The current time as a Unix timestamp.
pub fn now() -> i64 {
    #[cfg(test)]
    if let Some(clock) = fixed_clock::get() {
        return clock.now;
    }
    Timestamp::now().as_second()
}

/// A clock for tests whose layout depends on the time: the current time, the
/// time zone, and the clock format, fixed for the calling thread until the
/// returned guard drops. Otherwise a sample built relative to now gains a day
/// separator or wider times depending on when and where the test runs.
#[cfg(test)]
pub mod fixed_clock {
    use std::cell::RefCell;

    #[derive(Clone)]
    pub struct Clock {
        pub now: i64,
        pub zone: jiff::tz::TimeZone,
        pub twelve_hour: bool,
    }

    thread_local! {
        static CLOCK: RefCell<Option<Clock>> = const { RefCell::new(None) };
    }

    pub(super) fn get() -> Option<Clock> {
        CLOCK.with(|clock| clock.borrow().clone())
    }

    /// Restores the thread's previous clock when dropped.
    #[must_use]
    pub struct Guard(Option<Clock>);

    impl Drop for Guard {
        fn drop(&mut self) {
            CLOCK.with(|clock| *clock.borrow_mut() = self.0.take());
        }
    }

    pub fn set(clock: Clock) -> Guard {
        Guard(CLOCK.with(|slot| slot.borrow_mut().replace(clock)))
    }
}

/// Case- and accent-insensitive matching without changing displayed names.
pub fn search_key(text: &str) -> String {
    use icu_normalizer::DecomposingNormalizerBorrowed;
    use icu_properties::{CodePointMapData, CodePointMapDataBorrowed, props::GeneralCategory};

    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    // Lowercasing the whole string after stripping the marks is four times
    // faster than mapping every character through `char::to_lowercase`.
    static MARKS: std::sync::OnceLock<CodePointMapDataBorrowed<'static, GeneralCategory>> =
        std::sync::OnceLock::new();
    let marks = MARKS.get_or_init(CodePointMapData::<GeneralCategory>::new);
    let decomposed = DecomposingNormalizerBorrowed::new_nfd().normalize(text);
    let mut stripped = String::with_capacity(decomposed.len());
    stripped.extend(
        decomposed
            .chars()
            .filter(|c| marks.get(*c) != GeneralCategory::NonspacingMark),
    );
    // A word-final Σ lowercases to ς, which would never match a query typed
    // with Σ: both forms become σ so one sigma matches the other. ß becomes
    // ss, as full case folding does, so "Weiß" matches "WEISS" typed. The
    // Turkish dotless ı becomes i, as İ already does once its dot is
    // stripped, so "Aydın" matches "aydin" or "AYDIN" typed on any layout.
    stripped
        .to_lowercase()
        .replace('ß', "ss")
        .chars()
        .map(|c| match c {
            'ς' => 'σ',
            'ı' => 'i',
            _ => c,
        })
        .collect()
}

/// The words of a message search, each once, folded by [`search_key`]. A
/// message matches when it holds every one, in any order and inside longer
/// words.
pub fn search_terms(query: &str) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    query
        .split_whitespace()
        .map(search_key)
        .filter(|term| !term.is_empty() && seen.insert(term.clone()))
        .collect()
}

/// Whether a contact search finds `name`. The whole `needle` may appear
/// anywhere in it, or each of its words may start a word of `name`, in
/// order: "will shak" finds "William Shakespeare", and "j d" finds
/// "John Doe". Both are search keys.
pub fn search_matches(name: &str, needle: &str) -> bool {
    if name.contains(needle) {
        return true;
    }
    let mut parts = search_words(needle).peekable();
    if parts.peek().is_none() {
        return false;
    }
    let mut words = search_words(name);
    parts.all(|part| words.any(|word| word.starts_with(part)))
}

/// The words of a name or query. Spaces and ASCII punctuation separate them,
/// so "~John Doe" and "John-Doe" both have "john" and "doe".
fn search_words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| c.is_whitespace() || c.is_ascii_punctuation())
        .filter(|word| !word.is_empty())
}

/// Duration such as "0:12".
pub fn duration(seconds: u32) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// File size such as "1.2 MB".
pub fn bytes(size: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = size as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{size} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Up to two initials for a fallback avatar.
pub fn initials(name: &str) -> String {
    let mut words = name
        .split(|character: char| character.is_whitespace() || character == '-')
        .filter(|word| word.chars().any(char::is_alphanumeric));
    let first = words.next();
    let last = words.next_back();
    let mut initials = String::new();
    for word in [first, last].into_iter().flatten() {
        if let Some(character) = word.chars().find(|character| character.is_alphanumeric()) {
            initials.extend(character.to_uppercase());
        }
    }
    if initials.is_empty() {
        initials.push('#');
    }
    initials
}

/// A finished call's length in words, as WhatsApp's call info gives it:
/// "45 s" under a minute, "12 min 34 s" under an hour, "1 h 2 min" past
/// one. A part that is zero is left out ("12 min", "1 h"), and each form is
/// a message of its own so a language orders and abbreviates the units its
/// own way.
pub fn call_length(locale: Locale, seconds: u64) -> String {
    use crate::i18n::gettext;
    let (hours, minutes, seconds) = (seconds / 3600, seconds % 3600 / 60, seconds % 60);
    let text = match (hours, minutes, seconds) {
        (0, 0, _) => gettext(locale, "{seconds} s"),
        (0, _, 0) => gettext(locale, "{minutes} min"),
        (0, _, _) => gettext(locale, "{minutes} min {seconds} s"),
        (_, 0, _) => gettext(locale, "{hours} h"),
        _ => gettext(locale, "{hours} h {minutes} min"),
    };
    text.replace("{hours}", &hours.to_string())
        .replace("{minutes}", &minutes.to_string())
        .replace("{seconds}", &seconds.to_string())
}

/// A running call's clock, as the call screen counts it: `m:ss`, or
/// `h:mm:ss` past an hour.
pub fn call_duration(seconds: u64) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds % 3600 / 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// Formats a phone number with a plus sign and country-appropriate grouping.
pub fn phone(digits: &str) -> String {
    formatted_phone(digits).to_string()
}

/// Compare a formatted phone query without building a copy for every chat.
/// A saved name needs the complete number. An unnamed chat also accepts
/// formatted fragments of the number that serves as its title.
fn formatted_phone_matches(digits: &str, needle: &str, whole: bool) -> bool {
    if !(needle
        .chars()
        .any(|c| matches!(c, '+' | '-' | '(' | ')' | '.'))
        || (whole && needle.chars().any(char::is_whitespace)))
        || !needle.chars().all(|c| {
            c.is_ascii_digit() || c.is_whitespace() || matches!(c, '+' | '-' | '(' | ')' | '.')
        })
    {
        return false;
    }
    let mut query = needle.bytes().filter(u8::is_ascii_digit);
    if whole {
        return query.eq(digits.bytes());
    }
    let Some(first) = query.next() else {
        return false;
    };
    let rest = query.clone().count();
    digits
        .as_bytes()
        .windows(rest + 1)
        .any(|part| part[0] == first && query.clone().eq(part[1..].iter().copied()))
}

pub fn phone_number_matches(digits: &str, needle: &str) -> bool {
    digits.contains(needle) || formatted_phone_matches(digits, needle, true)
}

/// Whether a phone chat without a name matches `needle` (a search key) by its
/// displayed number. Keeps the formatted title's `+` and word-prefix rules
/// while caching the formatting, so a phone search does not parse every
/// number every frame.
pub fn phone_title_matches(digits: &str, needle: &str) -> bool {
    if digits.contains(needle) || needle == "+" {
        return true;
    }
    // A leading plus denotes an international prefix.
    if let Some(rest) = needle.trim_start().strip_prefix('+') {
        if !rest
            .chars()
            .all(|c| c.is_ascii_digit() || c.is_whitespace() || matches!(c, '-' | '(' | ')' | '.'))
        {
            return false;
        }
        let prefix: String = rest.chars().filter(char::is_ascii_digit).collect();
        return !prefix.is_empty() && digits.starts_with(&prefix);
    }
    if formatted_phone_matches(digits, needle, false)
        || formatted_phone_matches(digits, needle, true)
    {
        return true;
    }
    if !needle
        .chars()
        .all(|c| c.is_ascii_digit() || c.is_whitespace() || c.is_ascii_punctuation())
    {
        return false;
    }
    search_matches(&formatted_phone(digits), needle)
}

/// The formatted number, remembered in a FIFO cache: the crate keeps only
/// 100 compiled patterns, so numbers from many countries cost a millisecond
/// or more each, every time.
fn formatted_phone(input: &str) -> std::sync::Arc<str> {
    use std::collections::{HashMap, VecDeque};
    use std::sync::{Arc, LazyLock, Mutex, PoisonError};

    const E164_MAX_DIGITS: usize = 15;
    const CACHED_NUMBERS: usize = 16_384;
    struct Cache {
        map: HashMap<Arc<str>, Arc<str>>,
        order: VecDeque<Arc<str>>,
    }
    static FORMATTED: LazyLock<Mutex<Cache>> = LazyLock::new(|| {
        Mutex::new(Cache {
            map: HashMap::new(),
            order: VecDeque::new(),
        })
    });
    let cleaned;
    let digits = if !input.is_empty() && input.bytes().all(|b| b.is_ascii_digit()) {
        input
    } else {
        cleaned = input
            .chars()
            .filter(char::is_ascii_digit)
            .collect::<String>();
        cleaned.as_str()
    };
    if digits.is_empty() {
        return Arc::from("");
    }
    if digits.len() > E164_MAX_DIGITS {
        return Arc::from(grouped(digits));
    }
    let cache = || FORMATTED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = cache().map.get(digits) {
        return Arc::clone(known);
    }
    let formatted: Arc<str> = Arc::from(
        international_format(digits)
            .or_else(|| brazilian_eight_digit(digits))
            .unwrap_or_else(|| grouped(digits)),
    );
    let mut cache = cache();
    if let Some(known) = cache.map.get(digits) {
        return Arc::clone(known);
    }
    if cache.map.len() >= CACHED_NUMBERS
        && let Some(old) = cache.order.pop_front()
    {
        cache.map.remove(&old);
    }
    let key: Arc<str> = Arc::from(digits);
    cache.order.push_back(Arc::clone(&key));
    cache.map.insert(key, Arc::clone(&formatted));
    formatted
}

/// Reads libphonenumber's metadata on a thread of its own, so the first
/// number the chat list formats does not wait for it on the interface
/// thread (about 50 ms in a release build).
pub fn prepare_phone_formats() {
    let _ = std::thread::Builder::new()
        .name("phone-formats".into())
        .spawn(|| international_format("41791234567"));
}

fn international_format(digits: &str) -> Option<String> {
    let number = phonenumber::parse(None, format!("+{digits}")).ok()?;
    phonenumber::is_valid(&number).then(|| {
        number
            .format()
            .mode(phonenumber::Mode::International)
            .to_string()
    })
}

/// Brazilian mobiles gained a leading 9 in 2012-2016, but WhatsApp still
/// knows many older accounts by the eight-digit number, which libphonenumber
/// rejects. Shows them as Brazil writes numbers, area code apart:
/// `+55 41 9876-5432`, not `+55 419 876 5432`. Only behind an area code
/// that could exist (11 to 99, no zero in it), so a number that is no
/// Brazilian number at all is not dressed as one.
fn brazilian_eight_digit(digits: &str) -> Option<String> {
    let national = digits
        .strip_prefix("55")
        .filter(|n| n.len() == 10 && n.bytes().take(2).all(|d| d != b'0'))?;
    let (area, subscriber) = national.split_at(2);
    let (first, last) = subscriber.split_at(4);
    Some(format!("+55 {area} {first}-{last}"))
}

fn grouped(digits: &str) -> String {
    let (country, national) = digits.split_at(country_code_len(digits).min(digits.len()));
    let mut out = format!("+{country}");
    let mut start = 0;
    while start < national.len() {
        let end = match national.len() - start {
            4 => national.len(),
            _ => (start + 3).min(national.len()),
        };
        out.push(' ');
        out.push_str(&national[start..end]);
        start = end;
    }
    out
}

/// Length of the ITU-T E.164 country calling code `digits` starts with.
///
/// The codes are prefix-free: only 1 and 7 have one digit, the two-digit
/// codes are listed here, and every other code has three.
fn country_code_len(digits: &str) -> usize {
    const TWO_DIGITS: [&str; 44] = [
        "20", "27", "30", "31", "32", "33", "34", "36", "39", "40", "41", "43", "44", "45", "46",
        "47", "48", "49", "51", "52", "53", "54", "55", "56", "57", "58", "60", "61", "62", "63",
        "64", "65", "66", "81", "82", "84", "86", "90", "91", "92", "93", "94", "95", "98",
    ];
    if digits.starts_with(['1', '7']) {
        1
    } else if TWO_DIGITS.iter().any(|code| digits.starts_with(code)) {
        2
    } else {
        3
    }
}

/// The machine's hostname, or an empty string if it cannot be read.
pub fn hostname() -> String {
    gethostname::gethostname().to_string_lossy().into_owned()
}

/// Stable id-derived avatar hue.
pub fn hue(seed: &str) -> f32 {
    let mut hash: u32 = 2_166_136_261;
    for byte in seed.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(16_777_619);
    }
    (hash % 360) as f32
}

/// Embedded SVG app logo used across platform surfaces.
const MARK: &[u8] = include_bytes!("../packaging/icons/zapfast.svg");
/// The same mark without its rim and shading, which blur below this size.
const SMALL_MARK: &[u8] = include_bytes!("../packaging/icons/zapfast-small.svg");
const SMALL_BELOW: usize = 40;

/// Rasterizes the logo to straight-alpha RGBA.
pub fn app_icon_rgba(size: usize) -> Vec<u8> {
    let mark = if size < SMALL_BELOW { SMALL_MARK } else { MARK };
    match render_mark(mark, size) {
        Some(rgba) => rgba,
        // Fall back to an accent disc if the embedded SVG cannot render.
        None => plain_disc(size),
    }
}

fn render_mark(mark: &[u8], size: usize) -> Option<Vec<u8>> {
    let side = size.max(1) as u32;
    let tree = resvg::usvg::Tree::from_data(mark, &resvg::usvg::Options::default()).ok()?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(side, side)?;
    let scale = side as f32 / tree.size().width();
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    Some(
        pixmap
            .pixels()
            .iter()
            .flat_map(|pixel| {
                let color = pixel.demultiply();
                [color.red(), color.green(), color.blue(), color.alpha()]
            })
            .collect(),
    )
}

fn plain_disc(size: usize) -> Vec<u8> {
    let mut rgba = vec![0u8; size * size * 4];
    let center = size as f32 / 2.0;
    let radius = center - 2.0;
    for y in 0..size {
        for x in 0..size {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let distance = ((px - center).powi(2) + (py - center).powi(2)).sqrt();
            let coverage = (radius - distance + 0.5).clamp(0.0, 1.0);
            let index = (y * size + x) * 4;
            rgba[index] = 0;
            rgba[index + 1] = 168;
            rgba[index + 2] = 132;
            rgba[index + 3] = (coverage * 255.0) as u8;
        }
    }
    rgba
}

/// Converts the logo to a monochrome macOS menu-bar template: the disc,
/// with the bubble cut out of it.
pub fn tray_template_rgba(size: usize) -> Vec<u8> {
    // The flat mark at every size: a template has no room for shading.
    let mut rgba = render_mark(SMALL_MARK, size).unwrap_or_else(|| plain_disc(size));
    // The disc's green against the ink's says how much of a pixel is disc.
    const INK: f32 = 14.0;
    const DISC: f32 = 168.0;
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let disc = ((f32::from(pixel[1]) - INK) / (DISC - INK)).clamp(0.0, 1.0);
        pixel[3] = (f32::from(pixel[3]) * disc).round() as u8;
        pixel[0] = 0;
        pixel[1] = 0;
        pixel[2] = 0;
    }
    rgba
}

/// The largest count the tray icon spells out; more reads "9+".
const TRAY_BADGE_MAX: u32 = 9;

/// A tray icon: the app's, or its monochrome shape.
type TrayIcon = fn(usize) -> Vec<u8>;

/// The tray icon and its monochrome template for `count` unread chats. The
/// tray takes plain functions, so each badge is one of its own.
pub fn tray_icons(count: u32) -> (TrayIcon, TrayIcon) {
    fn pair<const COUNT: u32>() -> (TrayIcon, TrayIcon) {
        (
            |size| badged(app_icon_rgba(size), size, COUNT, false),
            |size| badged(tray_template_rgba(size), size, COUNT, true),
        )
    }
    match tray_badge_level(count) {
        0 => (app_icon_rgba, tray_template_rgba),
        1 => pair::<1>(),
        2 => pair::<2>(),
        3 => pair::<3>(),
        4 => pair::<4>(),
        5 => pair::<5>(),
        6 => pair::<6>(),
        7 => pair::<7>(),
        8 => pair::<8>(),
        9 => pair::<9>(),
        _ => pair::<{ TRAY_BADGE_MAX + 1 }>(),
    }
}

/// What the tray's badge shows for `count`: counts above
/// `TRAY_BADGE_MAX` draw alike, so they need no new icon.
pub fn tray_badge_level(count: u32) -> u32 {
    count.min(TRAY_BADGE_MAX + 1)
}

/// Five rows of three columns per digit from 1 to 9, top bit first, small
/// enough to read in a tray icon.
const BADGE_DIGITS: [[u8; 5]; 9] = [
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b011, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b010, 0b010, 0b010],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];
const BADGE_PLUS: [u8; 5] = [0b000, 0b010, 0b111, 0b010, 0b000];

/// Draws the unread badge on the top right of an icon: a disc with a clear
/// ring around it and the count inside. In a `template`, which is one colour
/// the panel may repaint, the digits are holes in the disc; otherwise they
/// are white on red. `level` comes from [`tray_badge_level`].
fn badged(mut rgba: Vec<u8>, size: usize, level: u32, template: bool) -> Vec<u8> {
    const RED: [u8; 3] = [0xe5, 0x39, 0x35];
    let radius = size as f32 * 0.3;
    let center = (size as f32 - radius, radius);
    let ring = size as f32 / 20.0;
    // The glyphs, in columns, with a column between two.
    let more = level > TRAY_BADGE_MAX;
    let digit = BADGE_DIGITS[(level.clamp(1, TRAY_BADGE_MAX) - 1) as usize];
    let columns = if more { 7 } else { 3 };
    let cell = (size / 16).max(1);
    let left = (center.0 - (columns * cell) as f32 / 2.0).round() as isize;
    let top = (center.1 - (5 * cell) as f32 / 2.0).round() as isize;
    let inked = |x: usize, y: usize| {
        let (x, y) = (x as isize - left, y as isize - top);
        if x < 0 || y < 0 {
            return false;
        }
        let (column, row) = (x as usize / cell, y as usize / cell);
        if row >= 5 || column >= columns {
            return false;
        }
        match column {
            0..=2 => digit[row] >> (2 - column) & 1 == 1,
            3 => false,
            _ => BADGE_PLUS[row] >> (6 - column) & 1 == 1,
        }
    };
    for (index, pixel) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (index % size, index / size);
        let distance =
            ((x as f32 + 0.5 - center.0).powi(2) + (y as f32 + 0.5 - center.1).powi(2)).sqrt();
        if distance >= radius + ring + 0.5 {
            continue;
        }
        let disc = (radius - distance + 0.5).clamp(0.0, 1.0);
        let colour = if template { [0, 0, 0] } else { RED };
        pixel[..3].copy_from_slice(&colour);
        pixel[3] = (disc * 255.0) as u8;
        if inked(x, y) {
            if template {
                pixel[3] = 0;
            } else {
                pixel[..4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
    }
    rgba
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_name_in_the_disappearing_messages_notice_stays_as_written() {
        let line = disappearing_change(Locale::English, "{duration}", 604_800);
        assert_eq!(
            line,
            format!(
                "{{duration}} changed the disappearing messages setting to {}",
                disappearing_value(Locale::English, 604_800)
            )
        );
    }

    /// A title ending in Σ and a query typed with Σ compare as the same letter.
    #[test]
    fn one_sigma_matches_the_other() {
        let key = super::search_key;
        assert_eq!(key("ΟΣ"), key("Οσ"));
        assert_eq!(key("ΜΆΙΟΣ"), "μαιοσ");
        assert!(key("ΜΆΙΟΣ").contains(&key("Σ")));
    }

    /// Save as names a file by its kind and local send time, as WhatsApp Web
    /// does, on a 24-hour clock whatever the system's, so a folder sorts by
    /// date (#801).
    #[test]
    fn a_saved_file_is_named_by_kind_and_local_send_time() {
        use std::path::Path;
        let berlin = jiff::tz::TimeZone::posix("CET-1CEST,M3.5.0,M10.5.0/3").expect("a zone");
        let _clock = super::fixed_clock::set(super::fixed_clock::Clock {
            now: 0,
            zone: berlin,
            twelve_hour: true,
        });
        let sent = "2026-08-06T18:07:49Z"
            .parse::<jiff::Timestamp>()
            .expect("a timestamp")
            .as_second();
        let cached = Path::new("/cache/media/15550101234_s_whatsapp_net-AB1C23.ogg");
        assert_eq!(
            super::saved_file_name("Audio", sent, cached).as_deref(),
            Some("WhatsApp Audio 2026-08-06 at 20.07.49.ogg")
        );
        assert_eq!(
            super::saved_file_name("Image", sent - 12 * 3600, Path::new("/cache/a.jpg")).as_deref(),
            Some("WhatsApp Image 2026-08-06 at 08.07.49.jpg"),
            "the morning keeps its leading zero and no AM"
        );
        assert_eq!(
            super::saved_file_name("Video", sent, Path::new("/cache/clip")).as_deref(),
            Some("WhatsApp Video 2026-08-06 at 20.07.49"),
            "a file without an extension gets no trailing dot"
        );
        assert_eq!(super::saved_file_name("Audio", i64::MAX, cached), None);
        assert_eq!(
            super::saved_file_name("Audio", 0, cached),
            None,
            "history files a message of unknown time at 0"
        );
    }

    #[test]
    fn a_call_length_reads_the_way_the_phone_shows_it() {
        assert_eq!(super::call_duration(0), "0:00");
        assert_eq!(super::call_duration(65), "1:05");
        assert_eq!(super::call_duration(3600 + 2 * 60 + 3), "1:02:03");
    }

    #[test]
    fn a_finished_call_length_reads_in_words() {
        use crate::i18n::Locale;
        let length = |seconds| super::call_length(Locale::English, seconds);
        assert_eq!(length(45), "45 s");
        assert_eq!(length(754), "12 min 34 s");
        assert_eq!(length(720), "12 min");
        assert_eq!(length(3725), "1 h 2 min");
        assert_eq!(length(3600), "1 h");
        assert_eq!(super::call_length(Locale::German, 754), "12 Min. 34 Sek.");
    }

    #[test]
    fn the_contact_editor_keeps_names_as_they_were_saved() {
        let names = |name, first| super::editor_names(name, first);
        let pair = |first: &str, last: &str| (first.to_owned(), last.to_owned());
        // A first name of several words, alone or with a last name (#314).
        assert_eq!(
            names("first second", Some("first second")),
            pair("first second", "")
        );
        assert_eq!(
            names("first second third", Some("first second")),
            pair("first second", "third")
        );
        assert_eq!(names("My Dih", Some("My Dih")), pair("My Dih", ""));
        // A first name the full name merely starts with, letter for letter,
        // is not the first word.
        assert_eq!(names("Mary Ann", Some("Mar")), pair("Mary Ann", ""));
        // Without a first name nothing is guessed at a space.
        assert_eq!(names(" Mary Ann Evans ", None), pair("Mary Ann Evans", ""));
        assert_eq!(names("Bob", Some("  ")), pair("Bob", ""));
        // Names written without spaces stay whole.
        assert_eq!(names("山田太郎", None), pair("山田太郎", ""));
        assert_eq!(names("山田太郎", Some("太郎")), pair("山田太郎", ""));
        assert_eq!(names("محمد علي", Some("محمد")), pair("محمد", "علي"));
    }

    #[test]
    fn a_day_filter_covers_the_local_day_across_clock_changes() {
        use jiff::civil::date;
        use jiff::tz::TimeZone;
        let second = |text: &str| {
            text.parse::<jiff::Timestamp>()
                .expect("a timestamp")
                .as_second()
        };
        // POSIX rules, so the test needs no time zone database.
        let berlin = TimeZone::posix("CET-1CEST,M3.5.0,M10.5.0/3").expect("a zone");
        assert_eq!(
            super::day_bounds_in(date(2026, 9, 23), &berlin),
            Some((
                second("2026-09-22T22:00:00Z"),
                second("2026-09-23T22:00:00Z")
            )),
            "an ordinary day runs from local midnight to local midnight"
        );
        let (from, until) = super::day_bounds_in(date(2026, 3, 29), &berlin).expect("a range");
        assert_eq!(until - from, 23 * 3_600, "spring forward loses an hour");
        let (from, until) = super::day_bounds_in(date(2026, 10, 25), &berlin).expect("a range");
        assert_eq!(until - from, 25 * 3_600, "fall back gains one");
        // Brazil once sprang forward at midnight: that day began at 01:00.
        let brasilia = TimeZone::posix("<-03>3<-02>,M11.1.0/0,M2.3.0/0").expect("a zone");
        assert_eq!(
            super::day_bounds_in(date(2018, 11, 4), &brasilia),
            Some((
                second("2018-11-04T03:00:00Z"),
                second("2018-11-05T02:00:00Z")
            ))
        );
    }

    /// GNOME's clock format comes from the portal as the bare value, not
    /// the quoted text `gsettings` printed.
    #[cfg(target_os = "linux")]
    #[test]
    fn gnome_clock_formats_are_recognized() {
        use super::clock_preference::clock_format;
        assert_eq!(clock_format(Some("12h")), Some(true));
        assert_eq!(clock_format(Some("24h")), Some(false));
        assert_eq!(clock_format(Some("'12h'")), None);
        assert_eq!(clock_format(Some("")), None);
        assert_eq!(clock_format(None), None);
    }

    #[test]
    fn clock_patterns_from_every_platform_are_recognized() {
        for pattern in [
            "h:mm:ss tt",
            "h a",
            "K:mm a",
            "%r",
            "%I:%M:%S %p",
            "%l:%M %p",
        ] {
            assert!(super::pattern_is_twelve_hour(pattern), "{pattern}");
        }
        for pattern in ["HH:mm:ss", "H:mm", "%T", "%H:%M:%S", "HH 'h' mm", "HH"] {
            assert!(!super::pattern_is_twelve_hour(pattern), "{pattern}");
        }
    }

    #[test]
    fn time_of_day_switches_between_24_and_12_hour() {
        assert_eq!(time_of_day(0, 5, false), "00:05");
        assert_eq!(time_of_day(14, 5, false), "14:05");
        assert_eq!(time_of_day(0, 5, true), "12:05 AM");
        assert_eq!(time_of_day(9, 5, true), "9:05 AM");
        assert_eq!(time_of_day(12, 0, true), "12:00 PM");
        assert_eq!(time_of_day(14, 5, true), "2:05 PM");
        assert_eq!(time_of_day(23, 59, true), "11:59 PM");
    }

    #[test]
    fn image_paths_keep_the_native_path_after_loader_conversion() {
        for path in [
            r"C:\Users\Ada\photo.jpg",
            r"C:\Users\A B\100% #猫.png",
            r"\\server\share\photo.jpg",
            r"\\?\C:\cache\photo.jpg",
        ] {
            let uri = super::image_uri_for_platform(path, true);
            // Mirrors egui_extras' Windows file loader: its first slash
            // selects a native path, otherwise it prepends a UNC prefix.
            assert_eq!(uri.strip_prefix("file:///").unwrap(), path);
        }
        assert_eq!(
            super::image_uri_for_platform("/home/ada/猫 #1.png", false),
            "file:///home/ada/猫 #1.png"
        );
    }

    #[test]
    fn image_loader_reads_native_paths() {
        use egui::load::BytesPoll;
        let dir = std::env::temp_dir().join(format!("zapfast-image-paths-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("猫 photo 100% #1.png");
        std::fs::write(&path, b"image bytes").unwrap();
        let ctx = egui::Context::default();
        egui_extras::install_image_loaders(&ctx);
        let uri = super::image_uri(&path);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            match ctx.try_load_bytes(&uri).unwrap() {
                BytesPoll::Ready { bytes, .. } => {
                    assert_eq!(bytes.as_ref(), b"image bytes");
                    break;
                }
                BytesPoll::Pending { .. } => {
                    assert!(std::time::Instant::now() < deadline);
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    use super::*;

    #[test]
    fn initials_take_first_and_last_word() {
        assert_eq!(initials("Ada Lovelace"), "AL");
        assert_eq!(initials("ada"), "A");
        assert_eq!(initials("  "), "#");
        assert_eq!(initials("🎉 Party Planning"), "PP");
    }

    #[test]
    fn a_message_search_is_its_folded_words_once_each() {
        use super::search_terms;
        assert_eq!(
            search_terms("  Reunião   AMANHÃ reuniao "),
            ["reuniao", "amanha"]
        );
        // A lone accent folds to nothing and is no word.
        assert_eq!(search_terms("\u{301} engine"), ["engine"]);
        assert!(search_terms(" \u{301} ").is_empty());
    }

    #[test]
    fn a_contact_search_matches_words_in_order() {
        let name = search_key("William Shakespeare");
        assert!(search_matches(&name, "will shak"));
        assert!(search_matches(&name, "w s"));
        assert!(search_matches(&name, "shake"));
        assert!(
            search_matches(&name, "liam"),
            "a plain substring still finds"
        );
        assert!(search_matches(&name, ""));
        assert!(
            !search_matches(&name, "-"),
            "a query with no words matches nothing"
        );
        assert!(
            !search_matches(&name, "shak will"),
            "words keep their order"
        );
        assert!(!search_matches(&name, "will x"));
        assert!(!search_matches(&name, "w w"), "one word cannot start two");
        let name = search_key("Ângela Ávila");
        assert!(search_matches(&name, "ang avi"), "accents are ignored");
        let name = search_key("John-Doe");
        assert!(search_matches(&name, "j d"), "a hyphen starts a new word");
        assert!(
            search_matches(&name, "-"),
            "punctuation alone still matches as a plain substring"
        );
        assert!(
            !search_matches(&search_key("Ada Lovelace"), "-"),
            "but never a name without it"
        );
        let name = search_key("~John Doe");
        assert!(
            search_matches(&name, "j d"),
            "a profile name's tilde is no word"
        );
        assert!(search_matches(&name, "jo"));
        let name = search_key("O'Brien");
        assert!(
            search_matches(&name, "o b"),
            "an apostrophe starts a new word"
        );
    }

    #[test]
    fn search_keys_drop_accents_in_other_scripts() {
        for (name, typed) in [
            ("Íñigo Muñoz", "inigo munoz"),
            ("Begoña Núñez", "BEGONA NUNEZ"),
            ("François Lefèvre", "francois lefevre"),
            ("Jürgen Müller", "jurgen muller"),
            ("Νίκος", "νικος"),
            ("Алёна", "алена"),
            ("مُحَمَّد", "محمد"),
            ("がくと", "かくと"),
            ("Weiß", "WEISS"),
            ("STRAẞE", "strasse"),
            ("Aydın Yıldız", "aydin yildiz"),
            ("Işık", "IŞIK"),
            ("Çağrı", "cagri"),
            ("İzmir", "izmir"),
            ("Ilgın", "ılgın"),
        ] {
            assert_eq!(search_key(name), search_key(typed), "{name}");
        }
    }

    #[test]
    fn the_shipped_icon_draws_without_svg_filters() {
        // Qt's SVG renderer rejects filter primitives such as feFuncA, and a
        // tray that asks for the themed icon then draws a missing-icon
        // marker (#396).
        let svg = std::str::from_utf8(MARK).expect("the icon is UTF-8");
        assert!(!svg.contains("<filter"), "packaging/icons/zapfast.svg");
    }

    #[test]
    fn formatted_numbers_match_names_and_phone_titles() {
        let digits = "525512345678";
        assert!(phone_title_matches(digits, "(55) 1234"));
        assert!(!phone_title_matches(digits, "55 9999"));
        assert!(!phone_title_matches(digits, "ana 55"));
        assert!(!phone_title_matches(digits, "---"));
        assert!(phone_title_matches(digits, "+52 55 1234-5678"));
        assert!(phone_title_matches(digits, "52 55 1234 5678"));
        assert!(phone_title_matches("12125551234", "+1 212"));
        assert!(!phone_title_matches("12125551234", "+255"));
        assert!(phone_title_matches(digits, "5512-3456"));
        assert!(!phone_title_matches(digits, "1 1 9"));
        assert!(phone_number_matches(digits, "+52 55 1234-5678"));
        assert!(phone_number_matches(digits, "52 55 1234 5678"));
        assert!(!phone_number_matches(digits, "55 1234"));
        assert!(phone_number_matches(digits, "551234"));
        assert!(!phone_number_matches(digits, "(55) 1234"));
        assert!(!phone_number_matches(digits, "55 12"));
    }

    #[test]
    fn phone_numbers_are_grouped() {
        assert_eq!(phone("393331234567"), "+39 333 123 4567");
        assert_eq!(phone("12125551234"), "+1 212-555-1234");
        assert_eq!(phone("79161234567"), "+7 916 123-45-67");
        assert_eq!(phone("584241234567"), "+58 424-1234567");
        assert_eq!(phone("2348031234567"), "+234 803 123 4567");
        assert_eq!(phone("447911123456"), "+44 7911 123456");
        assert_eq!(phone("4915123456789"), "+49 1512 3456789");
        assert_eq!(phone("919876543210"), "+91 98765 43210");
        assert_eq!(phone("8613812345678"), "+86 138 1234 5678");
        assert_eq!(phone("41791234567"), "+41 79 123 45 67");
        assert_eq!(phone("41441234567"), "+41 44 123 45 67");
        assert_eq!(phone("41800123456"), "+41 800 123 456");
        assert_eq!(phone("+41 79 123 45 67"), "+41 79 123 45 67");
        assert_eq!(phone("33612345678"), "+33 6 12 34 56 78");
        assert_eq!(phone("33142685300"), "+33 1 42 68 53 00");
        assert_eq!(phone("33899123456"), "+33 899 12 34 56");
        assert_eq!(phone("262692123456"), "+262 692 12 34 56");
        assert_eq!(phone("590690123456"), "+590 690 12 34 56");
        assert_eq!(phone("594694123456"), "+594 694 12 34 56");
        assert_eq!(phone("596696123456"), "+596 696 12 34 56");
        assert_eq!(phone("5511999999999"), "+55 11 99999-9999");
        assert_eq!(phone("551140028922"), "+55 11 4002-8922");
        assert_eq!(phone("551149508333"), "+55 11 4950-8333");
        assert_eq!(phone("+55 (11) 99999-9999"), "+55 11 99999-9999");
        assert_eq!(phone("551199999999"), "+55 11 9999-9999");
        assert_eq!(phone("554198765432"), "+55 41 9876-5432");
        // No Brazilian area code has a zero in it.
        assert_eq!(phone("550198765432"), "+55 019 876 5432");
        assert_eq!(phone("551098765432"), "+55 109 876 5432");
        assert_eq!(phone("15551234567"), "+1 555 123 4567");
        assert_eq!(phone("97150123456"), "+971 501 234 56");
        assert_eq!(phone("3361234567"), "+33 612 345 67");
        assert_eq!(phone("4179123456"), "+41 791 234 56");
        assert_eq!(phone("1234567890123456"), "+1 234 567 890 123 456");
        assert_eq!(phone("50481234567"), "+504 8123-4567");
        assert_eq!(phone("50422345678"), "+504 2234-5678");
        assert_eq!(phone(""), "");
    }

    #[test]
    fn stamps_fall_back_to_dates() {
        let when = Timestamp::from_second(1_700_000_000)
            .expect("valid")
            .to_zoned_datetime(jiff::tz::TimeZone::UTC);
        let date = when.date();
        assert_eq!(
            stamp_relative_to(Locale::English, date, date, &when),
            time_of_day(22, 13, twelve_hour_clock())
        );
        assert_eq!(
            stamp_relative_to(Locale::English, date, date.tomorrow().expect("date"), &when),
            "Yesterday"
        );
        assert_eq!(
            stamp_relative_to(
                Locale::English,
                date,
                date.checked_add(jiff::Span::new().days(3)).expect("date"),
                &when
            ),
            "Tuesday"
        );
        assert_eq!(
            stamp_relative_to(
                Locale::English,
                date,
                date.checked_add(jiff::Span::new().days(30)).expect("date"),
                &when
            ),
            "14 Nov 2023"
        );
    }

    /// Last seen reads as on the phone: the time today and yesterday, the
    /// weekday and time within the week, and the date after that.
    #[test]
    fn last_seen_names_the_day_and_the_time() {
        // Tuesday 14 November 2023, 22:13 UTC.
        let when = Timestamp::from_second(1_700_000_000)
            .expect("valid")
            .to_zoned_datetime(jiff::tz::TimeZone::UTC);
        let date = when.date();
        let time = time_of_day(22, 13, twelve_hour_clock());
        let later = |days: i64| {
            date.checked_add(jiff::Span::new().days(days))
                .expect("date")
        };
        let english = |today| last_seen_relative_to(Locale::English, today, &when);
        assert_eq!(english(date), format!("last seen today at {time}"));
        assert_eq!(
            english(date.yesterday().expect("date")),
            format!("last seen today at {time}"),
            "a timestamp slightly ahead of our clock is still today"
        );
        assert_eq!(english(later(1)), format!("last seen yesterday at {time}"));
        assert_eq!(english(later(3)), format!("last seen Tuesday at {time}"));
        assert_eq!(english(later(6)), format!("last seen Tuesday at {time}"));
        assert_eq!(english(later(7)), "last seen 14 Nov 2023");
        assert_eq!(english(later(30)), "last seen 14 Nov 2023");

        // Mid-sentence weekdays keep their capital only where the language
        // writes one.
        assert_eq!(
            last_seen_relative_to(Locale::Italian, later(3), &when),
            format!("ultimo accesso martedì alle {time}")
        );
        assert_eq!(
            last_seen_relative_to(Locale::German, later(3), &when),
            format!("zuletzt online am Dienstag um {time}")
        );
        for locale in Locale::ALL {
            for days in [0, 1, 3, 30] {
                let line = last_seen_relative_to(locale, later(days), &when);
                assert!(!line.contains('{'), "{locale:?} {days}: {line}");
            }
        }
    }

    #[test]
    fn short_dates_take_whole_characters_in_every_locale() {
        for locale in Locale::ALL {
            for month in 1..=12 {
                let date = jiff::civil::date(2024, month, 5);
                let short = short_date(locale, date);
                let day = if locale == Locale::Czech { "5. " } else { "5 " };
                assert!(
                    short.starts_with(day) && short.ends_with(" 2024"),
                    "{short}"
                );
            }
        }
        assert_eq!(
            short_date(Locale::German, jiff::civil::date(2024, 3, 5)),
            "5 Mär 2024"
        );
        assert_eq!(
            short_date(Locale::Arabic, jiff::civil::date(2024, 9, 5)),
            "5 سبتمبر 2024"
        );
    }

    /// Arabic weekday names all start with "ال", so the day filter heads its
    /// columns with one distinct letter each.
    #[test]
    fn arabic_weekday_headings_are_distinct() {
        let headings = weekday_headings(Locale::Arabic);
        assert_eq!(
            headings,
            ["ن", "ث", "ر", "خ", "ج", "س", "ح"].map(String::from)
        );
    }

    /// A catalog with no month form for dates, every one until a language
    /// declines its names, keeps its translated name: asking for the form
    /// must not turn the date English (#1162).
    #[test]
    fn a_date_keeps_its_translated_month_without_the_form_for_dates() {
        let date = jiff::civil::date(2026, 11, 26);
        for locale in Locale::ALL {
            let plain = month_name(locale, 11);
            if plain == "November" {
                continue;
            }
            let long = long_date(locale, date);
            assert!(long.ends_with(" 2026") && long.contains(" 26"), "{long}");
            assert!(!long.contains("November"), "{long}");
            let short = short_date(locale, date);
            assert!(
                short.starts_with("26") && short.ends_with(" 2026"),
                "{short}"
            );
            if !plain.starts_with("Nov") {
                assert!(!short.contains("Nov"), "{short}");
            }
        }
    }

    /// Polish writes a month after a day's number in its genitive form,
    /// "26 listopada 2026", and a calendar heading in the plain one (#1162).
    #[test]
    fn polish_dates_take_the_month_in_a_date() {
        let date = jiff::civil::date(2026, 11, 26);
        assert_eq!(
            long_date(Locale::Polish, date),
            format!(
                "{}, 26 listopada 2026",
                weekday_name(Locale::Polish, date.weekday())
            )
        );
        assert_eq!(short_date(Locale::Polish, date), "26 lis 2026");
        assert_eq!(month_heading(Locale::Polish, date), "listopad 2026");
        assert_eq!(month_in_date(Locale::Polish, 9), "września");
    }

    /// Czech writes a month after a day's number in its genitive form too.
    #[test]
    fn czech_dates_take_the_month_in_a_date() {
        let date = jiff::civil::date(2026, 11, 26);
        assert_eq!(month_in_date(Locale::Czech, 11), "listopadu");
        assert_eq!(month_in_date(Locale::Czech, 9), "září");
        assert_eq!(month_heading(Locale::Czech, date), "listopad 2026");
        assert!(long_date(Locale::Czech, date).ends_with(" 26. listopadu 2026"));
        assert_eq!(short_date(Locale::Czech, date), "26. lis 2026");
        assert_eq!(
            short_date(Locale::Czech, jiff::civil::date(2024, 6, 5)),
            "5. čvn 2024"
        );
        assert_eq!(
            short_date(Locale::Czech, jiff::civil::date(2024, 7, 5)),
            "5. čvc 2024"
        );
        let shorts: std::collections::HashSet<_> = (1..=12)
            .map(|month| short_date(Locale::Czech, jiff::civil::date(2024, month, 5)))
            .collect();
        assert_eq!(shorts.len(), 12);
    }

    /// Czech puts a weekday in the accusative after its preposition in a
    /// time phrase, "naposledy ve středu", while headings keep "středa".
    #[test]
    fn czech_weekdays_take_their_case_in_a_phrase() {
        use jiff::civil::Weekday;
        assert_eq!(
            weekday_in_phrase(Locale::Czech, Weekday::Wednesday),
            "ve středu"
        );
        assert_eq!(
            weekday_in_phrase(Locale::Czech, Weekday::Sunday),
            "v neděli"
        );
        assert_eq!(weekday_name(Locale::Czech, Weekday::Wednesday), "středa");
        assert_eq!(
            weekday_in_phrase(Locale::English, Weekday::Wednesday),
            "Wednesday"
        );
        assert_eq!(
            weekday_in_phrase(Locale::Polish, Weekday::Wednesday),
            weekday_name(Locale::Polish, Weekday::Wednesday)
        );
    }

    #[test]
    fn portuguese_stamps_are_translated() {
        let when = Timestamp::from_second(1_700_000_000)
            .expect("valid")
            .to_zoned_datetime(jiff::tz::TimeZone::UTC);
        let date = when.date();
        for locale in [Locale::PortugueseBrazil, Locale::PortuguesePortugal] {
            assert_eq!(
                stamp_relative_to(locale, date, date.tomorrow().expect("date"), &when),
                "Ontem",
                "{locale:?}"
            );
            assert_eq!(
                stamp_relative_to(
                    locale,
                    date,
                    date.checked_add(jiff::Span::new().days(3)).expect("date"),
                    &when
                ),
                "Terça-feira",
                "{locale:?}"
            );
        }
    }

    #[test]
    fn turkish_stamps_are_translated() {
        let when = Timestamp::from_second(1_700_000_000)
            .expect("valid")
            .to_zoned_datetime(jiff::tz::TimeZone::UTC);
        let date = when.date();
        assert_eq!(
            stamp_relative_to(Locale::Turkish, date, date.tomorrow().expect("date"), &when),
            "Dün"
        );
        assert_eq!(
            stamp_relative_to(
                Locale::Turkish,
                date,
                date.checked_add(jiff::Span::new().days(3)).expect("date"),
                &when
            ),
            "Salı"
        );
    }

    #[test]
    fn sizes_and_durations_read_naturally() {
        assert_eq!(bytes(512), "512 B");
        assert_eq!(bytes(2_048), "2.0 KB");
        assert_eq!(bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(duration(75), "1:15");
    }

    /// Only WhatsApp's own durations get a name, an explicit zero reads as
    /// off, and a chat whose timer nobody has mentioned has no line at all.
    #[test]
    fn disappearing_timers_read_as_whatsapp_words_them() {
        let line = |seconds| {
            crate::util::disappearing_line(Locale::English, seconds)
                .unwrap_or_default()
                .replace("Disappearing messages: ", "")
        };
        assert_eq!(line(Some(0)), "Off");
        assert_eq!(line(Some(86_400)), "24 hours");
        assert_eq!(line(Some(604_800)), "7 days");
        assert_eq!(line(Some(7_776_000)), "90 days");
        assert_eq!(line(Some(3_600)), "3600s");
        assert_eq!(
            crate::util::disappearing_line(Locale::English, None),
            None,
            "an unknown timer says nothing"
        );
    }

    #[test]
    fn a_timer_change_notice_names_who_and_to_what() {
        let notice = crate::util::disappearing_change;
        assert_eq!(
            notice(Locale::English, "You", 604_800),
            "You changed the disappearing messages setting to 7 days"
        );
        assert_eq!(
            notice(Locale::English, "Ada", 7_776_000),
            "Ada changed the disappearing messages setting to 90 days"
        );
        assert_eq!(
            notice(Locale::English, "You", 0),
            "You turned off disappearing messages"
        );
    }

    #[test]
    fn icon_is_opaque_in_the_middle_and_clear_at_the_corners() {
        let icon = app_icon_rgba(32);
        assert_eq!(icon[3], 0);
        let middle = (16 * 32 + 16) * 4;
        assert_eq!(icon[middle + 3], 255);
    }

    /// The menu-bar template is the disc with the bubble cut out: solid in
    /// the bubble's middle, clear along its outline and outside the disc.
    #[test]
    fn the_tray_icon_counts_unread_chats_up_to_nine_and_more() {
        use super::{app_icon_rgba, tray_icons, tray_template_rgba};
        let size = 32;
        assert_eq!(tray_icons(0).0(size), app_icon_rgba(size));
        assert_eq!(tray_icons(0).1(size), tray_template_rgba(size));
        assert_eq!(tray_icons(10).0(size), tray_icons(250).0(size));
        let icons: Vec<_> = (1..=10).map(|count| tray_icons(count).0(size)).collect();
        for (index, icon) in icons.iter().enumerate() {
            assert_ne!(*icon, app_icon_rgba(size));
            for other in &icons[index + 1..] {
                assert_ne!(icon, other, "each count draws differently");
            }
        }
        // The digits are white on the colour icon and holes in the template,
        // so they survive being painted one colour.
        let white = |rgba: &[u8]| rgba.as_chunks::<4>().0.contains(&[255, 255, 255, 255]);
        assert!(white(&tray_icons(5).0(size)));
        let template = tray_icons(5).1(size);
        let pixel = |x: usize, y: usize| template[(y * size + x) * 4 + 3];
        let (radius, centre) = (size as f32 * 0.3, size as f32 * 0.7);
        let (x, y) = (centre as usize, radius as usize);
        assert_ne!(tray_template_rgba(size), template);
        assert!((0..size).any(|column| pixel(column, y) == 255));
        assert!(
            (x - 4..x + 4).any(|column| pixel(column, y) == 0),
            "a hole inside the disc"
        );
        for size in [16, 22, 36, 64] {
            assert_eq!(tray_icons(12).0(size).len(), size * size * 4);
            assert_eq!(tray_icons(12).1(size).len(), size * size * 4);
        }
    }

    #[test]
    fn the_tray_template_cuts_the_bubble_out_of_the_disc() {
        let size = 64;
        let template = tray_template_rgba(size);
        let alpha = |x: usize, y: usize| template[(y * size + x) * 4 + 3];
        assert_eq!(alpha(0, 0), 0);
        assert_eq!(alpha(32, 32), 255, "inside the bubble is disc");
        assert_eq!(alpha(32, 4), 255, "so is the rim above it");
        let outline = (0..32).map(|y| alpha(32, y)).min().unwrap();
        assert!(outline < 40, "the outline is cut out: {outline}");
        assert!(
            template
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[..3] == [0, 0, 0])
        );
    }

    /// Both marks render, the large one with its filters.
    #[test]
    fn both_marks_render() {
        assert!(render_mark(MARK, 128).is_some());
        assert!(render_mark(SMALL_MARK, 22).is_some());
    }
}

#[cfg(test)]
mod international_phone_tests {
    /// Supported formatting preserves every recipient digit and rejects extra suffixes.
    #[test]
    fn supported_formatting_never_swallows_extra_recipient_digits() {
        for input in ["+1 (555) 123-4567", "15551234567", "  +55 11 99999-9999  "] {
            assert!(super::international_phone(input).is_some(), "{input}");
        }
        for input in [
            "+1 (555) 123-4567 ext. 89",
            "05512345678",
            "1234567890123456",
            "123456",
            "++15551234567",
            "1+5551234567",
            "+1 (555 1234567",
            "١٥٥٥١٢٣٤٥٦٧",
        ] {
            assert!(super::international_phone(input).is_none(), "{input}");
        }
    }

    use phonenumber::country::Id;

    fn read(input: &str, home: Option<Id>) -> Option<String> {
        super::international_phone_with_default(input, home)
    }

    /// The account's own number names its region, and a number libphonenumber
    /// cannot place still names its country code's main region.
    #[test]
    fn the_home_region_comes_from_the_account_number() {
        assert_eq!(super::home_region("393123456789"), Some(Id::IT));
        assert_eq!(super::home_region("12015550123"), Some(Id::US));
        assert_eq!(super::home_region("447400123456"), Some(Id::GB));
        assert_eq!(super::home_region("15550000001"), Some(Id::US));
        assert_eq!(super::home_region(""), None);
    }

    /// A number valid only as dialled at home gets the home country code;
    /// Italian landlines keep the 0 that is part of the number.
    #[test]
    fn a_number_valid_only_at_home_gets_the_home_country_code() {
        assert_eq!(
            read("02 1234 5678", Some(Id::IT)),
            Some("390212345678".into())
        );
        assert_eq!(
            read("312 345 6789", Some(Id::IT)),
            Some("393123456789".into())
        );
        assert_eq!(
            read("06 12 34 56 78", Some(Id::FR)),
            Some("33612345678".into())
        );
        assert_eq!(
            read("07400 123456", Some(Id::GB)),
            Some("447400123456".into())
        );
        assert_eq!(
            read("0151 23456789", Some(Id::DE)),
            Some("4915123456789".into())
        );
        assert_eq!(
            read("8 912 345-67-89", Some(Id::RU)),
            Some("79123456789".into())
        );
        assert_eq!(
            read("1 (201) 555-0123", Some(Id::US)),
            Some("12015550123".into())
        );
    }

    /// International digits typed without a plus stay international when they
    /// mean nothing at home, as they did before the home region was known.
    #[test]
    fn a_number_valid_only_abroad_stays_international() {
        assert_eq!(
            read("49 151 23456789", Some(Id::IT)),
            Some("4915123456789".into())
        );
        assert_eq!(
            read("44 7400 123456", Some(Id::US)),
            Some("447400123456".into())
        );
        assert_eq!(
            read("39 312 345 6789", Some(Id::FR)),
            Some("393123456789".into())
        );
    }

    /// Both readings are valid: as international digits, and as dialled in `home`.
    fn valid_both_ways(digits: &str, home: Id) -> bool {
        let valid = |number: Result<phonenumber::PhoneNumber, _>| {
            number.is_ok_and(|number| phonenumber::is_valid(&number))
        };
        valid(phonenumber::parse(None, format!("+{digits}")))
            && valid(phonenumber::parse(Some(home), digits))
    }

    /// When both readings are valid, a trunk prefix or a mobile number only
    /// at home picks the home reading; otherwise the digits stay international.
    #[test]
    fn a_number_valid_both_ways_prefers_international_unless_home_says_otherwise() {
        // +7 495 123-45-67 (Moscow) or +84 95 123 4567 (a Vietnamese mobile):
        // Russia's trunk prefix 8 picks Moscow.
        assert!(valid_both_ways("84951234567", Id::RU));
        assert_eq!(
            read("8 495 123-45-67", Some(Id::RU)),
            Some("74951234567".into())
        );
        // +1 201-555-0123 or +20 15 550123, an Egyptian landline.
        assert!(valid_both_ways("2015550123", Id::US));
        assert_eq!(
            read("(201) 555-0123", Some(Id::US)),
            Some("12015550123".into())
        );
        // +39 361 234 5678, an Italian mobile, or +36 1 234 5678 in Budapest.
        assert!(valid_both_ways("3612345678", Id::IT));
        assert_eq!(
            read("361 234 5678", Some(Id::IT)),
            Some("393612345678".into())
        );
        // +1 501-612-3456 in Arkansas or +501 612-3456, a mobile in Belize:
        // either could be a mobile, so the digits stay international.
        assert!(valid_both_ways("5016123456", Id::US));
        assert_eq!(
            read("501 612 3456", Some(Id::US)),
            Some("5016123456".into())
        );
    }

    /// When neither reading is valid, the strict international rule decides.
    #[test]
    fn a_number_valid_neither_way_follows_the_strict_rule() {
        assert_eq!(
            read("15550000001", Some(Id::IT)),
            Some("15550000001".into())
        );
        assert_eq!(
            read("15550000001", Some(Id::US)),
            Some("15550000001".into())
        );
        assert_eq!(read("0123456789", Some(Id::US)), None);
        assert_eq!(read("not a number", Some(Id::US)), None);
        assert_eq!(read("+1 555 1234567 ext. 89", Some(Id::US)), None);
    }

    /// A plus or 00 marks an international number, read as typed whatever the
    /// home region; without a home region only the strict rule applies.
    #[test]
    fn plus_and_00_numbers_and_unknown_regions_are_read_as_typed() {
        assert_eq!(
            read("+1 (201) 555-0123", Some(Id::IT)),
            Some("12015550123".into())
        );
        assert_eq!(
            read("+39 02 1234 5678", Some(Id::US)),
            Some("390212345678".into())
        );
        assert_eq!(read("+02 1234 5678", Some(Id::IT)), None);
        assert_eq!(
            read("0044 7400 123456", Some(Id::US)),
            Some("447400123456".into())
        );
        assert_eq!(read("0044 7400 123456", None), Some("447400123456".into()));
        assert_eq!(read("4915123456789", None), Some("4915123456789".into()));
        assert_eq!(read("02 1234 5678", None), None);
    }
}

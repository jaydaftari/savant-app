//! Dates as Google's activity pages write them (YouTube and Gemini history in Takeout), in the
//! account's language: "May 12, 2026, 9:14:00 AM PDT", "12 Mar 2024, 14:05:33 GMT",
//! "27.08.2026, 20:04:54 MESZ", "20 may 2026, 5:39:37 p.m. GMT-03:00", "2026年5月12日 14:05:33 JST"…
//!
//! The date's parts are told apart by their shape (a month name in any of the common languages, a
//! four-digit year, a time with colons) rather than by one fixed format per language, and the
//! whole text has to be used up: a sentence that merely contains a date isn't one.

use std::sync::LazyLock;

use chrono::{DateTime, FixedOffset, Local, NaiveDate, TimeZone, Utc};
use regex::Regex;

/// "GMT", "UTC+2", "GMT-03:00", "[GMT+08:00]", "(UTC+05:30)".
static OFFSET: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)[\[(]?\b(?:gmt|utc)(?:\s*([+-])\s*(\d{1,2})(?::?(\d{2}))?)?\b[\])]?").ok());
/// "9:14", "14:05:33".
static COLON_TIME: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?:^|[^\d:])(\d{1,2}):(\d{2})(?::(\d{2}))?(?:$|[^\d:])").ok());
/// "20.04.54" (Finnish, Danish…), only when there's no time with colons.
static DOT_TIME: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?:^|[^\d.])(\d{1,2})\.(\d{2})(?:\.(\d{2}))?(?:$|[^\d.])").ok());
/// "AM", "p.m.", "p. m." right after the time, or Arabic's ص (morning) and م (evening).
static MERIDIEM: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^\s*(?:([ap])\.?\s?m\b\.?|(ص|م)(?:\s|$))").ok());
/// Before the time in Chinese, Japanese and Korean.
static CJK_MERIDIEM: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(上午|下午|午前|午後|오전|오후)").ok());
/// "2026年5月12日", "2026년 5월 12일".
static CJK_DATE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(\d{4})\s*(?:年|년)\s*(\d{1,2})\s*(?:月|월)\s*(\d{1,2})\s*(?:日|일)?(?:\s*\([^)]*\))?").ok()
});
/// A plain "GMT" right after a time, ending a date ("12 Jan 2026, 14:05:33 GMT").
static PLAIN_GMT: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\d:\d{2}\s+GMT\s*$").ok());
/// "27.08.2026", "2026/05/12", "2026-05-12", "2026. 5. 12.".
static NUMERIC_DATE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(\d{1,4})\s*([./-])\s*(\d{1,2})\s*[./-]\s*(\d{2,4})\.?").ok());

/// Zones whose dates write the month first.
const NORTH_AMERICAN_ZONES: &[&str] =
    &["EST", "EDT", "CST", "CDT", "MST", "MDT", "PST", "PDT", "AKST", "AKDT", "HST", "AST", "ADT", "NST", "NDT"];

/// Weekdays some languages start a date with ("Tuesday, May 12, 2026"), in the languages the
/// months are known in (short forms only where they can't be a month).
const WEEKDAYS: &[&str] = &[
    "monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday", "mon", "tue", "tues", "wed", "thu",
    "thur", "thurs", "fri", "sat", "sun", "montag", "dienstag", "mittwoch", "donnerstag", "freitag", "samstag",
    "sonntag", "lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi", "dimanche", "lunes", "martes", "miércoles",
    "jueves", "viernes", "sábado", "domingo", "lunedì", "martedì", "mercoledì", "giovedì", "venerdì", "sabato",
    "segunda", "terça", "quarta", "quinta", "sexta", "feira", "maandag", "dinsdag", "woensdag", "donderdag", "vrijdag",
    "zaterdag", "zondag",
];

/// Little words some languages put around a date's parts ("12 de mayo de 2026", "2026 г.",
/// "à 14:05", "klo 20.04").
const FILLERS: &[&str] = &[
    "de", "del", "à", "a", "às", "as", "um", "at", "klo", "kl", "kello", "o", "om", "alle", "ore", "г", "r", "в", "w",
];

/// A moment as a Google activity page writes it, in any of the common languages and clocks, in
/// the zone it names ("PDT", "MESZ", "GMT-03:00"). A zone it doesn't know, or none, is taken as
/// this computer's. `None` for anything that isn't just a date and time.
pub fn activity_time(text: &str) -> Option<DateTime<Utc>> {
    activity_time_in(text, false)
}

/// Whether a history page's "IST" is Irish summer time (+1) rather than India's (+5:30), given
/// the dates of its entries as written. Google's Irish English writes Ireland's winter as plain
/// "GMT" and its summer as "IST", so a page with entries dated in plain "GMT" is Irish. Only the
/// dates count: a video title or an answer that says "9:30 GMT" doesn't.
pub fn irish_time<'a>(dates: impl IntoIterator<Item = &'a str>) -> bool {
    dates.into_iter().any(|date| PLAIN_GMT.as_ref().is_some_and(|re| re.is_match(date)))
}

/// Like `activity_time`, with "IST" read as Irish summer time when `irish` (see `irish_time`).
pub fn activity_time_in(text: &str, irish: bool) -> Option<DateTime<Utc>> {
    let clean: String = text
        .chars()
        .map(|c| match c {
            '\u{a0}' | '\u{202f}' | '\u{2009}' | '\u{2007}' | '\u{200a}' => ' ',
            '\u{2212}' | '\u{2013}' => '-',
            '\u{200e}' | '\u{200f}' | '\u{feff}' => ' ',
            c => c,
        })
        .collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty() || clean.chars().count() > 80 || !clean.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    // In North America "5/12/2026" is May 12.
    let month_first = clean.rsplit(' ').next().is_some_and(|zone| NORTH_AMERICAN_ZONES.contains(&zone));
    let (zone, rest) = take_zone(&clean, irish)?;
    let rest = rest.to_lowercase();
    let (mut hour, minute, second, mut rest) = take_time(&rest)?;
    if let Some((pm, without)) = take_meridiem(&rest) {
        if hour > 12 {
            return None;
        }
        // Japanese writes half past noon as 午後0:30.
        hour = match (pm, hour) {
            (true, h) if h < 12 => h + 12,
            (false, 12) => 0,
            (_, h) => h,
        };
        rest = without;
    }
    let date = take_date(&rest, month_first)?;
    let naive = date.and_hms_opt(hour, minute, second)?;
    match zone {
        Zone::Fixed(offset) => offset.from_local_datetime(&naive).single().map(|t| t.with_timezone(&Utc)),
        Zone::Local => Local.from_local_datetime(&naive).earliest().map(|t| t.with_timezone(&Utc)),
    }
}

enum Zone {
    Fixed(FixedOffset),
    /// Not named, or a name that isn't known: this computer's.
    Local,
}

/// The zone at the end (or wherever "GMT+…" is), and the text without it. `None` when an offset
/// is out of range.
fn take_zone(text: &str, irish: bool) -> Option<(Zone, String)> {
    if let Some(caps) = OFFSET.as_ref().and_then(|re| re.captures(text)) {
        let whole = caps.get(0)?;
        let offset = match (caps.get(1), caps.get(2)) {
            (Some(sign), Some(hours)) => {
                let hours: i32 = hours.as_str().parse().ok()?;
                let minutes: i32 = caps.get(3).map_or(Some(0), |m| m.as_str().parse().ok())?;
                if hours > 14 || minutes > 59 {
                    return None;
                }
                let seconds = hours * 3600 + minutes * 60;
                FixedOffset::east_opt(if sign.as_str() == "-" { -seconds } else { seconds })?
            }
            _ => FixedOffset::east_opt(0)?,
        };
        let mut rest = text.to_owned();
        rest.replace_range(whole.range(), " ");
        return Some((Zone::Fixed(offset), rest));
    }
    if let Some((before, last)) = text.rsplit_once(' ') {
        let name = last.trim_matches(['(', ')', '[', ']']);
        let letters = name.len() >= 2 && name.len() <= 6 && name.chars().all(|c| c.is_ascii_alphabetic());
        let meridiem = matches!(name.to_ascii_lowercase().as_str(), "am" | "pm");
        if letters && !meridiem {
            let irish_summer = irish && name.eq_ignore_ascii_case("IST");
            if let Some(offset) = if irish_summer { FixedOffset::east_opt(3600) } else { zone_offset(name) } {
                return Some((Zone::Fixed(offset), before.to_owned()));
            }
            // Capitals that aren't a month or a filler word: a zone this table doesn't know.
            if name.chars().all(|c| c.is_ascii_uppercase())
                && month_number(&name.to_lowercase()).is_none()
                && !FILLERS.contains(&name.to_lowercase().as_str())
            {
                return Some((Zone::Local, before.to_owned()));
            }
        }
    }
    Some((Zone::Local, text.to_owned()))
}

/// (hour, minute, second, the text without the time).
fn take_time(text: &str) -> Option<(u32, u32, u32, String)> {
    let caps = COLON_TIME
        .as_ref()
        .and_then(|re| re.captures(text))
        .or_else(|| DOT_TIME.as_ref().and_then(|re| re.captures(text)))?;
    let (hour, minute) = (caps.get(1)?, caps.get(2)?);
    let second = caps.get(3).map_or(Some(0), |s| s.as_str().parse().ok())?;
    let (hour, minute): (u32, u32) = (hour.as_str().parse().ok()?, minute.as_str().parse().ok()?);
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    // The match includes a character on each side: put back what isn't the time.
    let start = caps.get(1)?.start();
    let end = caps.get(3).or(caps.get(2))?.end();
    let mut rest = text.to_owned();
    rest.replace_range(start..end, " \u{1}");
    Some((hour, minute, second, rest))
}

/// Whether the time is after noon, from "PM" after it or 下午 before it, and the text without the
/// marker (and without the time's place-holder).
fn take_meridiem(text: &str) -> Option<(bool, String)> {
    let at = text.find('\u{1}')?;
    let after = &text[at + 1..];
    if let Some(caps) = MERIDIEM.as_ref().and_then(|re| re.captures(after)) {
        let whole = caps.get(0)?;
        let pm = caps.get(1).map_or_else(|| caps.get(2).is_some_and(|m| m.as_str() == "م"), |m| m.as_str() == "p");
        return Some((pm, format!("{}{}", &text[..at], &after[whole.end()..])));
    }
    if let Some(m) = CJK_MERIDIEM.as_ref().and_then(|re| re.find(text)) {
        let pm = matches!(m.as_str(), "下午" | "午後" | "오후");
        let mut rest = text.to_owned();
        rest.replace_range(m.range(), " ");
        return Some((pm, rest.replace('\u{1}', " ")));
    }
    None
}

/// The date in what's left once the zone and the time are taken out. Everything else has to be
/// punctuation or a filler word.
fn take_date(text: &str, month_first: bool) -> Option<NaiveDate> {
    let text = text.replace('\u{1}', " ");
    let (date, rest) = if let Some(caps) = CJK_DATE.as_ref().and_then(|re| re.captures(&text)) {
        let date = NaiveDate::from_ymd_opt(caps[1].parse().ok()?, caps[2].parse().ok()?, caps[3].parse().ok()?)?;
        let mut rest = text.clone();
        rest.replace_range(caps.get(0)?.range(), " ");
        (date, rest)
    } else if let Some(caps) = NUMERIC_DATE.as_ref().and_then(|re| re.captures(&text)) {
        let n = |i: usize| caps.get(i).and_then(|m| m.as_str().parse::<u32>().ok());
        let (a, b, c) = (n(1)?, n(3)?, n(4)?);
        let (year, month, day) = if caps[1].len() == 4 {
            (a, b, c)
        } else if &caps[2] == "/" && (b > 12 || (month_first && a <= 12)) {
            // "5/31/2025": the month first.
            (c, a, b)
        } else {
            (c, b, a)
        };
        let year = if year < 100 { year + 2000 } else { year };
        let date = NaiveDate::from_ymd_opt(i32::try_from(year).ok()?, month, day)?;
        let mut rest = text.clone();
        rest.replace_range(caps.get(0)?.range(), " ");
        (date, rest)
    } else {
        let words: Vec<&str> = text.split(|c: char| !c.is_alphabetic()).filter(|w| !w.is_empty()).collect();
        let mut months = words.iter().filter_map(|w| month_number(w));
        let month = months.next()?;
        if months.next().is_some() {
            return None;
        }
        let numbers: Vec<&str> = text.split(|c: char| !c.is_ascii_digit()).filter(|n| !n.is_empty()).collect();
        let [first, second] = numbers[..] else { return None };
        let (year, day) = if first.len() == 4 { (first, second) } else { (second, first) };
        if year.len() != 4 || day.len() > 2 {
            return None;
        }
        let date = NaiveDate::from_ymd_opt(year.parse().ok()?, month, day.parse().ok()?)?;
        let rest: String = text.chars().filter(|c| !c.is_ascii_digit()).collect();
        let rest = rest
            .split(|c: char| !c.is_alphabetic())
            .filter(|w| !w.is_empty() && month_number(w).is_none())
            .collect::<Vec<_>>()
            .join(" ");
        (date, rest)
    };
    let leftover_ok = rest
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .all(|w| FILLERS.contains(&w) || WEEKDAYS.contains(&w) || w == "日" || w == "일");
    leftover_ok.then_some(date)
}

/// A month's number from its name or short name (lowercase) in English, German, French, Spanish,
/// Italian, Portuguese, Dutch, the Scandinavian languages, Polish, Turkish, Indonesian and Russian.
fn month_number(word: &str) -> Option<u32> {
    const MONTHS: [&[&str]; 12] = [
        &[
            "jan", "january", "januar", "jänner", "jän", "janv", "janvier", "ene", "enero", "gen", "gennaio",
            "janeiro", "januari", "januar", "tammi", "stycznia", "sty", "styczeń", "oca", "ocak", "января", "янв",
            "январь",
        ],
        &[
            "feb", "february", "februar", "févr", "fevr", "février", "fevrier", "febrero", "febbraio", "fev",
            "fevereiro", "februari", "helmi", "lutego", "lut", "luty", "şub", "şubat", "subat", "февраля", "февр",
            "фев", "февраль",
        ],
        &[
            "mar", "march", "märz", "mär", "mrz", "maerz", "mars", "marzo", "março", "marco", "maart", "mrt", "mars",
            "maalis", "marca", "marzec", "mart", "марта", "мар", "март",
        ],
        &[
            "apr", "april", "avr", "avril", "abr", "abril", "aprile", "huhti", "kwietnia", "kwi", "kwiecień", "nis",
            "nisan", "апреля", "апр", "апрель",
        ],
        &["may", "mai", "mayo", "mag", "maggio", "maio", "mei", "maj", "touko", "maja", "mayıs", "mayis", "мая", "май"],
        &[
            "jun", "june", "juni", "juin", "junio", "giu", "giugno", "junho", "kesä", "czerwca", "cze", "czerwiec",
            "haz", "haziran", "июня", "июн", "июнь",
        ],
        &[
            "jul", "july", "juli", "juil", "juillet", "julio", "lug", "luglio", "julho", "heinä", "lipca", "lip",
            "lipiec", "tem", "temmuz", "июля", "июл", "июль",
        ],
        &[
            "aug", "august", "août", "aout", "ago", "agosto", "augustus", "elo", "sierpnia", "sie", "sierpień", "ağu",
            "ağustos", "agu", "agt", "agustus", "августа", "авг", "август",
        ],
        &[
            "sep",
            "sept",
            "september",
            "septembre",
            "septiembre",
            "setiembre",
            "set",
            "settembre",
            "setembro",
            "syys",
            "września",
            "wrz",
            "wrzesień",
            "eyl",
            "eylül",
            "сентября",
            "сент",
            "сен",
            "сентябрь",
        ],
        &[
            "oct", "october", "okt", "oktober", "octobre", "octubre", "ott", "ottobre", "out", "outubro", "loka",
            "października", "paź", "październik", "eki", "ekim", "октября", "окт", "октябрь",
        ],
        &[
            "nov", "november", "novembre", "noviembre", "novembro", "marras", "listopada", "lis", "listopad", "kas",
            "kasım", "ноября", "нояб", "ноя", "ноябрь",
        ],
        &[
            "dec", "december", "dez", "dezember", "déc", "décembre", "decembre", "dic", "diciembre", "dicembre",
            "dezembro", "des", "desember", "joulu", "grudnia", "gru", "grudzień", "ara", "aralık", "декабря", "дек",
            "декабрь",
        ],
    ];
    // Finnish months end in "-kuuta" ("toukokuuta"): their stem names them.
    let word = word.strip_suffix("kuuta").or_else(|| word.strip_suffix("kuu")).unwrap_or(word);
    MONTHS.iter().position(|names| names.contains(&word)).and_then(|i| u32::try_from(i + 1).ok())
}

/// The offset of a zone Google names in its activity pages ("PDT", "CEST", "MESZ"…). `None` for
/// one it doesn't know.
pub fn zone_offset(zone: &str) -> Option<FixedOffset> {
    let minutes = match zone.to_ascii_uppercase().as_str() {
        "Z" | "UTC" | "GMT" | "WET" | "WEZ" | "UT" => 0,
        "BST" | "WEST" | "WESZ" | "CET" | "MEZ" | "HNEC" | "WAT" => 60,
        "CEST" | "MESZ" | "HAEC" | "EET" | "OEZ" | "SAST" | "CAT" => 120,
        "EEST" | "OESZ" | "MSK" | "EAT" | "TRT" => 180,
        "IRST" => 210,
        "GST" => 240,
        "PKT" | "UZT" => 300,
        "IST" => 330,
        "NPT" => 345,
        "BDT" => 360,
        "ICT" | "WIB" => 420,
        "SGT" | "HKT" | "AWST" | "PHT" | "MYT" | "WITA" => 480,
        "JST" | "KST" | "WIT" => 540,
        "ACST" => 570,
        "AEST" => 600,
        "ACDT" => 630,
        "AEDT" => 660,
        "NZST" => 720,
        "NZDT" => 780,
        "HST" => -600,
        "HDT" | "AKST" => -540,
        "AKDT" | "PST" | "HNP" => -480,
        "PDT" | "MST" | "HAP" | "HNR" => -420,
        "MDT" | "CST" | "HAR" | "HNC" => -360,
        "CDT" | "EST" | "HAC" | "HNE" | "COT" | "PET" => -300,
        "EDT" | "AST" | "HAE" | "VET" | "CLT" | "BOT" | "PYT" => -240,
        "NST" => -210,
        "ADT" | "BRT" | "ART" | "UYT" | "CLST" => -180,
        "NDT" => -150,
        "BRST" => -120,
        _ => return None,
    };
    FixedOffset::east_opt(minutes * 60)
}

/// The order of day, month and year in a file's numeric dates (Netflix, PayPal…).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    DayMonthYear,
    MonthDayYear,
    YearMonthDay,
}

/// The three numbers of a date like "5/12/26", "12.05.2026" or "2026-05-12".
pub(crate) fn date_parts(text: &str) -> Option<[u32; 3]> {
    let parts: Vec<&str> = text.trim().split(['/', '.', '-']).map(str::trim).filter(|p| !p.is_empty()).collect();
    let [a, b, c] = parts[..] else { return None };
    Some([a.parse().ok()?, b.parse().ok()?, c.parse().ok()?])
}

/// Which order a file writes its dates in. Exports follow the account's country ("5/12/26" in
/// the US, "12/05/2026" in the UK, "12.05.26" in Germany), so it's read from the dates
/// themselves: a first number over 12 must be a day, a second one over 12 must be. When no date
/// settles it, two-digit years with slashes are American and everything else is day first.
pub fn date_order<'a>(dates: impl Iterator<Item = &'a str>) -> Order {
    let mut seen_slash_short_year = false;
    let mut any = false;
    for text in dates {
        let Some([a, b, c]) = date_parts(text) else { continue };
        let first = text.trim().split(['/', '.', '-']).next().unwrap_or_default();
        if first.len() == 4 {
            return Order::YearMonthDay;
        }
        if a > 12 && b <= 12 {
            return Order::DayMonthYear;
        }
        if b > 12 && a <= 12 {
            return Order::MonthDayYear;
        }
        any = true;
        seen_slash_short_year |= text.contains('/') && c < 100;
    }
    if any && seen_slash_short_year { Order::MonthDayYear } else { Order::DayMonthYear }
}

pub fn parse_day(text: &str, order: Order) -> Option<NaiveDate> {
    let [a, b, c] = date_parts(text)?;
    let (year, month, day) = match order {
        Order::DayMonthYear => (c, b, a),
        Order::MonthDayYear => (c, a, b),
        Order::YearMonthDay => (a, b, c),
    };
    let year = if year < 100 { 2000 + year } else { year };
    NaiveDate::from_ymd_opt(i32::try_from(year).ok()?, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(s: &str) -> Option<DateTime<Utc>> {
        DateTime::parse_from_rfc3339(s).ok().map(|t| t.with_timezone(&Utc))
    }

    #[test]
    fn dates_in_many_languages_keep_the_zone_they_name() {
        let cases = [
            ("May 12, 2026, 9:14:00 AM PDT", "2026-05-12T16:14:00Z"),
            ("May 31, 2025, 11:48:41\u{202f}AM GMT-03:00", "2025-05-31T14:48:41Z"),
            ("12 Mar 2024, 14:05:33 GMT", "2024-03-12T14:05:33Z"),
            ("27.08.2026, 20:04:54 MESZ", "2026-08-27T18:04:54Z"),
            ("20 may 2026, 5:39:37\u{a0}p.\u{a0}m. GMT-03:00", "2026-05-20T20:39:37Z"),
            ("20 may 2026, 5:39:37 a. m. GMT-03:00", "2026-05-20T08:39:37Z"),
            ("12 mag 2026, 14:05:33 CEST", "2026-05-12T12:05:33Z"),
            ("12 mei 2026 14:05:33 CEST", "2026-05-12T12:05:33Z"),
            ("12 de mai. de 2026, 14:05:33 BRT", "2026-05-12T17:05:33Z"),
            ("12 déc. 2025, 09:14:00 UTC+01:00", "2025-12-12T08:14:00Z"),
            ("2026年5月12日 下午2:05:33 [GMT+08:00]", "2026-05-12T06:05:33Z"),
            ("2026年5月12日 14:05:33 JST", "2026-05-12T05:05:33Z"),
            ("2026/05/12 14:05:33 JST", "2026-05-12T05:05:33Z"),
            ("12 мая 2026 г., 14:05:33 MSK", "2026-05-12T11:05:33Z"),
            ("12.5.2026 klo 20.04.54 UTC+3", "2026-05-12T17:04:54Z"),
            ("12 Mai 2026, 12:00:00 PM CEST", "2026-05-12T10:00:00Z"),
            ("12 Mai 2026, 12:30:00 AM CEST", "2026-05-11T22:30:00Z"),
            ("17. Aug. 2026, 22:14:48 MESZ", "2026-08-17T20:14:48Z"),
            ("17 Ağu 2026, 22:14:48 GMT+3", "2026-08-17T19:14:48Z"),
            ("22 ago 2022 00:07:31 CDT", "2022-08-22T05:07:31Z"),
            ("23\u{200f}/07\u{200f}/2026\u{60c} 4:20:22 م CEST", "2026-07-23T14:20:22Z"),
            ("30\u{200f}/07\u{200f}/2026\u{60c} 12:23:06 ص CEST", "2026-07-29T22:23:06Z"),
        ];
        for (text, want) in cases {
            assert_eq!(activity_time(text), utc(want), "{text}");
        }
        assert!(activity_time("May 12, 2026, 9:14:00 AM").is_some(), "no zone: this computer's");
        assert!(activity_time("May 12, 2026, 9:14:00 AM WAKT").is_some(), "an unknown zone: this computer's");
    }

    #[test]
    fn ist_is_irish_on_a_page_that_also_has_plain_gmt() {
        assert!(irish_time(["12 Jan 2026, 14:05:33 GMT", "12 May 2026, 14:05:33 IST"]));
        assert_eq!(activity_time_in("12 May 2026, 14:05:33 IST", true), utc("2026-05-12T13:05:33Z"));
        assert!(!irish_time(["12 May 2026, 14:05:33 IST", "12 Mar 2026, 9:00:00 GMT+05:30"]));
        assert_eq!(activity_time("12 May 2026, 14:05:33 IST"), utc("2026-05-12T08:35:33Z"), "India");
    }

    #[test]
    fn odd_text_never_panics() {
        let pool = [
            "12", "2026", "May", "mai", ":", ".", "/", "-", " ", "14:05:33", "9:14", "AM", "p. m.", "ص", "م", "下午",
            "午前", "年", "月", "日", "GMT", "UTC+5:30", "[", "]", "(", ")", "İ", "ß", "\u{a0}", "\u{200f}", "\u{1}",
            "😀", "klo", "20.04.54", "г.", "CEST", "IST", "GMT-03:00", "오후", "1.2.3", "99999", "0", "00", "Ağu",
        ];
        let mut seed: u64 = 0x1234_5678;
        let mut next = || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            seed
        };
        for _ in 0..20_000 {
            let mut text = String::new();
            for _ in 0..(next() >> 60) + 1 {
                let r = next();
                text.push_str(pool[(r >> 33) as usize % pool.len()]);
                if r & 1 == 0 {
                    text.push(' ');
                }
            }
            let _ = activity_time_in(&text, true);
        }
    }

    #[test]
    fn us_numeric_dates_japanese_afternoons_and_weekdays_are_read() {
        assert_eq!(activity_time("5/12/2026, 9:14:00 AM EDT"), utc("2026-05-12T13:14:00Z"));
        assert_eq!(activity_time("2026/05/12 午後0:05:33 JST"), utc("2026-05-12T03:05:33Z"));
        assert_eq!(activity_time("2026/05/12 午前0:05:33 JST"), utc("2026-05-11T15:05:33Z"));
        assert_eq!(activity_time("Tuesday, May 12, 2026, 9:14:00 AM PDT"), utc("2026-05-12T16:14:00Z"));
        assert_eq!(activity_time("Dienstag, 12. Mai 2026, 14:05:33 MESZ"), utc("2026-05-12T12:05:33Z"));
        // Elsewhere the day comes first.
        assert_eq!(activity_time("5/12/2026, 14:05:33 CEST"), utc("2026-12-05T12:05:33Z"));
    }

    #[test]
    fn text_that_merely_contains_a_date_is_not_one() {
        assert_eq!(activity_time("Prompted What happened on May 12, 2026, 9:14:00 AM PDT?"), None);
        assert_eq!(activity_time("Watched a video that has been removed"), None);
        assert_eq!(activity_time("May 12, 2026"), None, "no time");
        assert_eq!(activity_time("13:00 Jan Feb 2026"), None, "two months");
        assert_eq!(activity_time("May 12, 2026, 19:14:00 PM"), None, "not a 12-hour time");
    }
}

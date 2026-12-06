//! Rule-based multilingual date parser for `DATE` spans, and the effective
//! date of a claim (`claim-extraction.md` "Dates"; `temporal-tracking.md` §2).
//!
//! A small closed set of formats, deterministic and testable:
//!
//! | Form | Example | Precision |
//! |---|---|---|
//! | ISO | `2004-03-17`, `2004-03` | day, month |
//! | Numeric, dotted | `17.03.2004`, `03.2004` | day, month |
//! | Numeric, slashed | `17/03/2004` (unambiguous only) | day; year when ambiguous |
//! | Month name | `17 March 2004`, `March 17th, 2004`, `17. März 2004`, `5 мая 2004 г.`, `marzec 2004` | day, month |
//! | Bare year | `2004`, `2004 r.` | year |
//!
//! Month names are known for en, de, pl, ru, uk, fi, sv, no, fr, es, pt, it
//! and el. Decades (`1990s`, `90er`, `1990-е`) and anything else give `None`;
//! the claim then takes its effective date from the document.

use std::sync::OnceLock;

use bb_core::enums::{DatePrecision, EffectiveSource};
use bb_core::text::match_form;
use bb_core::time::PartialDate;
use time::{Date, Month, OffsetDateTime};

/// Earliest year accepted as an event date.
const MIN_YEAR: i32 = 1800;
/// Latest year accepted as an event date.
const MAX_YEAR: i32 = 2100;
/// A month name must have at least this many characters to match as a
/// prefix of an inflected form (`tammikuuta`, `stycznia` is listed itself).
const MIN_PREFIX_CHARS: usize = 7;

/// Month names per language: nominative and, where the language inflects
/// month names in dates, the genitive / partitive. Normalised with the
/// matching form at first use, so they are written here as people write them.
const MONTH_NAMES: &[(&str, u8)] = &[
    // English
    ("january", 1),
    ("february", 2),
    ("march", 3),
    ("april", 4),
    ("may", 5),
    ("june", 6),
    ("july", 7),
    ("august", 8),
    ("september", 9),
    ("october", 10),
    ("november", 11),
    ("december", 12),
    ("jan", 1),
    ("feb", 2),
    ("mar", 3),
    ("apr", 4),
    ("jun", 6),
    ("jul", 7),
    ("aug", 8),
    ("sep", 9),
    ("sept", 9),
    ("oct", 10),
    ("nov", 11),
    ("dec", 12),
    // German
    ("januar", 1),
    ("jänner", 1),
    ("februar", 2),
    ("märz", 3),
    ("mai", 5),
    ("juni", 6),
    ("juli", 7),
    ("oktober", 10),
    ("dezember", 12),
    ("okt", 10),
    ("dez", 12),
    // Polish (nominative, genitive)
    ("styczeń", 1),
    ("stycznia", 1),
    ("luty", 2),
    ("lutego", 2),
    ("marzec", 3),
    ("marca", 3),
    ("kwiecień", 4),
    ("kwietnia", 4),
    ("maj", 5),
    ("maja", 5),
    ("czerwiec", 6),
    ("czerwca", 6),
    ("lipiec", 7),
    ("lipca", 7),
    ("sierpień", 8),
    ("sierpnia", 8),
    ("wrzesień", 9),
    ("września", 9),
    ("październik", 10),
    ("października", 10),
    ("listopad", 11),
    ("listopada", 11),
    ("grudzień", 12),
    ("grudnia", 12),
    // Russian (nominative, genitive)
    ("январь", 1),
    ("января", 1),
    ("февраль", 2),
    ("февраля", 2),
    ("март", 3),
    ("марта", 3),
    ("апрель", 4),
    ("апреля", 4),
    ("май", 5),
    ("мая", 5),
    ("июнь", 6),
    ("июня", 6),
    ("июль", 7),
    ("июля", 7),
    ("август", 8),
    ("августа", 8),
    ("сентябрь", 9),
    ("сентября", 9),
    ("октябрь", 10),
    ("октября", 10),
    ("ноябрь", 11),
    ("ноября", 11),
    ("декабрь", 12),
    ("декабря", 12),
    // Ukrainian (nominative, genitive)
    ("січень", 1),
    ("січня", 1),
    ("лютий", 2),
    ("лютого", 2),
    ("березень", 3),
    ("березня", 3),
    ("квітень", 4),
    ("квітня", 4),
    ("травень", 5),
    ("травня", 5),
    ("червень", 6),
    ("червня", 6),
    ("липень", 7),
    ("липня", 7),
    ("серпень", 8),
    ("серпня", 8),
    ("вересень", 9),
    ("вересня", 9),
    ("жовтень", 10),
    ("жовтня", 10),
    ("листопад", 11),
    ("листопада", 11),
    ("грудень", 12),
    ("грудня", 12),
    // Finnish (inflected forms match by prefix)
    ("tammikuu", 1),
    ("helmikuu", 2),
    ("maaliskuu", 3),
    ("huhtikuu", 4),
    ("toukokuu", 5),
    ("kesäkuu", 6),
    ("heinäkuu", 7),
    ("elokuu", 8),
    ("syyskuu", 9),
    ("lokakuu", 10),
    ("marraskuu", 11),
    ("joulukuu", 12),
    // Swedish
    ("januari", 1),
    ("februari", 2),
    ("mars", 3),
    ("augusti", 8),
    // Norwegian
    ("desember", 12),
    // French
    ("janvier", 1),
    ("février", 2),
    ("avril", 4),
    ("juin", 6),
    ("juillet", 7),
    ("août", 8),
    ("septembre", 9),
    ("octobre", 10),
    ("novembre", 11),
    ("décembre", 12),
    // Spanish
    ("enero", 1),
    ("febrero", 2),
    ("marzo", 3),
    ("abril", 4),
    ("mayo", 5),
    ("junio", 6),
    ("julio", 7),
    ("agosto", 8),
    ("septiembre", 9),
    ("setiembre", 9),
    ("octubre", 10),
    ("noviembre", 11),
    ("diciembre", 12),
    // Portuguese
    ("janeiro", 1),
    ("fevereiro", 2),
    ("março", 3),
    ("maio", 5),
    ("junho", 6),
    ("julho", 7),
    ("setembro", 9),
    ("outubro", 10),
    ("novembro", 11),
    ("dezembro", 12),
    // Italian
    ("gennaio", 1),
    ("febbraio", 2),
    ("aprile", 4),
    ("maggio", 5),
    ("giugno", 6),
    ("luglio", 7),
    ("settembre", 9),
    ("ottobre", 10),
    ("dicembre", 12),
    // Greek (nominative, genitive)
    ("Ιανουάριος", 1),
    ("Ιανουαρίου", 1),
    ("Φεβρουάριος", 2),
    ("Φεβρουαρίου", 2),
    ("Μάρτιος", 3),
    ("Μαρτίου", 3),
    ("Απρίλιος", 4),
    ("Απριλίου", 4),
    ("Μάιος", 5),
    ("Μαΐου", 5),
    ("Ιούνιος", 6),
    ("Ιουνίου", 6),
    ("Ιούλιος", 7),
    ("Ιουλίου", 7),
    ("Αύγουστος", 8),
    ("Αυγούστου", 8),
    ("Σεπτέμβριος", 9),
    ("Σεπτεμβρίου", 9),
    ("Οκτώβριος", 10),
    ("Οκτωβρίου", 10),
    ("Νοέμβριος", 11),
    ("Νοεμβρίου", 11),
    ("Δεκέμβριος", 12),
    ("Δεκεμβρίου", 12),
];

/// Short words that may stand between a day number and a month name
/// (`5 de mayo`, `5th of May`, `den 5. Mai`, `5 του Μαΐου`).
const DAY_FILLERS: &[&str] = &[
    "de", "of", "th", "st", "nd", "rd", "er", "den", "го", "του", "le", "el", "the", "del", "di",
];

/// Tokens that may directly follow a year without making it a decade
/// (`2004r.`, `2004г.`, `2004р.`).
const YEAR_SUFFIXES: &[&str] = &["r", "г", "р", "гг", "году", "года", "год", "roku", "rok"];

/// The matching form used inside this module: `match_form` plus final sigma
/// folded, so Greek month names compare equal in every position.
fn fold(s: &str) -> String {
    match_form(s).replace('ς', "σ")
}

fn month_table() -> &'static [(String, u8)] {
    static TABLE: OnceLock<Vec<(String, u8)>> = OnceLock::new();
    TABLE.get_or_init(|| {
        MONTH_NAMES
            .iter()
            .map(|(name, m)| (fold(name), *m))
            .collect()
    })
}

fn month_of(token: &str) -> Option<u8> {
    let table = month_table();
    if let Some((_, m)) = table.iter().find(|(name, _)| name == token) {
        return Some(*m);
    }
    table
        .iter()
        .find(|(name, _)| {
            name.chars().count() >= MIN_PREFIX_CHARS && token.starts_with(name.as_str())
        })
        .map(|(_, m)| *m)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Num,
    Alpha,
    Punct,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Tok {
    kind: Kind,
    text: String,
    start: usize,
    end: usize,
}

impl Tok {
    fn num(&self) -> Option<u32> {
        if self.kind == Kind::Num && self.text.len() <= 4 {
            self.text.parse().ok()
        } else {
            None
        }
    }

    fn digits(&self) -> usize {
        if self.kind == Kind::Num {
            self.text.len()
        } else {
            0
        }
    }

    fn is_punct(&self, chars: &[char]) -> bool {
        self.kind == Kind::Punct && self.text.chars().next().is_some_and(|c| chars.contains(&c))
    }
}

fn tokenise(s: &str) -> Vec<Tok> {
    let mut out: Vec<Tok> = Vec::new();
    for (i, c) in s.char_indices() {
        let kind = if c.is_ascii_digit() {
            Kind::Num
        } else if c.is_alphabetic() {
            Kind::Alpha
        } else if c.is_whitespace() {
            continue;
        } else {
            Kind::Punct
        };
        let end = i + c.len_utf8();
        match out.last_mut() {
            Some(last) if last.kind == kind && last.end == i && kind != Kind::Punct => {
                last.text.push(c);
                last.end = end;
            }
            _ => out.push(Tok {
                kind,
                text: c.to_string(),
                start: i,
                end,
            }),
        }
    }
    out
}

fn year_value(tok: &Tok) -> Option<i32> {
    if tok.digits() != 4 {
        return None;
    }
    let y = i32::try_from(tok.num()?).ok()?;
    (MIN_YEAR..=MAX_YEAR).contains(&y).then_some(y)
}

/// Whether the token at `idx` is a plain year: four digits in range, not
/// glued to letters (a decade such as `1990s`) and not part of a longer
/// number written with separators.
fn is_plain_year(toks: &[Tok], idx: usize) -> bool {
    let Some(tok) = toks.get(idx) else {
        return false;
    };
    if year_value(tok).is_none() {
        return false;
    }
    if let Some(next) = toks.get(idx + 1) {
        if next.start == tok.end {
            if next.kind == Kind::Alpha && !YEAR_SUFFIXES.contains(&next.text.as_str()) {
                return false;
            }
            // `1990-е`, `1990-talet`: a hyphen glued to the year and to letters.
            if next.is_punct(&['-']) {
                if let Some(after) = toks.get(idx + 2) {
                    if after.kind == Kind::Alpha && after.start == next.end {
                        return false;
                    }
                }
            }
        }
    }
    if idx > 0 {
        let prev = &toks[idx - 1];
        if prev.end == tok.start && prev.kind == Kind::Alpha {
            return false;
        }
    }
    true
}

fn full_date(year: i32, month: u32, day: u32) -> Option<PartialDate> {
    let m = Month::try_from(u8::try_from(month).ok()?).ok()?;
    let d = u8::try_from(day).ok()?;
    Date::from_calendar_date(year, m, d)
        .ok()
        .map(PartialDate::day)
}

fn month_date(year: i32, month: u32) -> Option<PartialDate> {
    PartialDate::month(year, u8::try_from(month).ok()?)
}

fn glued(a: &Tok, b: &Tok) -> bool {
    a.end == b.start
}

/// `YYYY-MM-DD`, `YYYY-MM`, `DD.MM.YYYY`, `DD/MM/YYYY`, `MM.YYYY`.
fn parse_numeric(toks: &[Tok]) -> Option<PartialDate> {
    for i in 0..toks.len() {
        let a = &toks[i];
        if a.kind != Kind::Num {
            continue;
        }
        let (Some(sep1), Some(b)) = (toks.get(i + 1), toks.get(i + 2)) else {
            continue;
        };
        if b.kind != Kind::Num || !glued(a, sep1) || !glued(sep1, b) {
            continue;
        }
        let third = match (toks.get(i + 3), toks.get(i + 4)) {
            (Some(sep2), Some(c))
                if c.kind == Kind::Num
                    && glued(b, sep2)
                    && glued(sep2, c)
                    && sep2.text == sep1.text =>
            {
                Some(c)
            }
            _ => None,
        };

        // ISO: year first, hyphens.
        if sep1.is_punct(&['-']) {
            if let (Some(year), Some(month)) = (year_value(a), b.num()) {
                if b.digits() <= 2 && (1..=12).contains(&month) {
                    if let Some(c) = third {
                        if let Some(day) = c.num().filter(|_| c.digits() <= 2) {
                            if let Some(d) = full_date(year, month, day) {
                                return Some(d);
                            }
                        }
                    }
                    return month_date(year, month);
                }
            }
            continue;
        }

        if !sep1.is_punct(&['.', '/']) || a.digits() > 2 {
            continue;
        }
        let dotted = sep1.is_punct(&['.']);
        let (Some(first), Some(second)) = (a.num(), b.num()) else {
            continue;
        };

        // DD.MM.YYYY or DD/MM/YYYY.
        if let Some(c) = third {
            let Some(year) = year_value(c) else {
                continue;
            };
            if b.digits() > 2 {
                continue;
            }
            if dotted || first > 12 {
                return full_date(year, second, first).or_else(|| PartialDate::year(year));
            }
            if second > 12 {
                // Month first (US style); only when it cannot be read the other way.
                return full_date(year, first, second).or_else(|| PartialDate::year(year));
            }
            if first == second {
                return full_date(year, first, second);
            }
            // 03/04/2004 is ambiguous: keep the year only.
            return PartialDate::year(year);
        }

        // MM.YYYY or MM/YYYY.
        if let Some(year) = year_value(b) {
            if (1..=12).contains(&first) && is_plain_year(toks, i + 2) {
                return month_date(year, first);
            }
        }
    }
    None
}

/// `17 March 2004`, `March 17th, 2004`, `17. März 2004`, `marzec 2004`.
fn parse_month_name(toks: &[Tok]) -> Option<PartialDate> {
    let (m_idx, month) = toks.iter().enumerate().find_map(|(i, t)| {
        if t.kind == Kind::Alpha {
            month_of(&t.text).map(|m| (i, m))
        } else {
            None
        }
    })?;

    // The year: the nearest plain year after the month name, else before it.
    let after = (m_idx + 1..toks.len()).find(|i| is_plain_year(toks, *i));
    let before = (0..m_idx).rev().find(|i| is_plain_year(toks, *i));
    let y_idx = after.or(before)?;
    let year = year_value(&toks[y_idx])?;

    // The day: a 1–2 digit number just before the month name (fillers and
    // punctuation may stand between), else just after it.
    let is_day = |t: &Tok| {
        t.kind == Kind::Num && t.digits() <= 2 && t.num().is_some_and(|d| (1..=31).contains(&d))
    };
    let mut day: Option<u32> = None;
    let mut j = m_idx;
    let mut steps = 0;
    while j > 0 && steps < 3 {
        j -= 1;
        steps += 1;
        let t = &toks[j];
        if is_day(t) {
            day = t.num();
            break;
        }
        let filler = t.kind == Kind::Punct
            || (t.kind == Kind::Alpha && DAY_FILLERS.contains(&t.text.as_str()));
        if !filler {
            break;
        }
    }
    if day.is_none() {
        let mut j = m_idx + 1;
        let mut steps = 0;
        while j < toks.len() && steps < 2 {
            let t = &toks[j];
            if is_day(t) {
                day = t.num();
                break;
            }
            if t.kind != Kind::Punct {
                break;
            }
            j += 1;
            steps += 1;
        }
    }

    let month = u32::from(month);
    match day {
        Some(d) => full_date(year, month, d).or_else(|| month_date(year, month)),
        None => month_date(year, month),
    }
}

fn parse_bare_year(toks: &[Tok]) -> Option<PartialDate> {
    let idx = (0..toks.len()).find(|i| is_plain_year(toks, *i))?;
    PartialDate::year(year_value(&toks[idx])?)
}

/// Parses the text of a `DATE` span. `None` when no supported form is found.
#[must_use]
pub fn parse_date(span_text: &str) -> Option<PartialDate> {
    let folded = fold(span_text);
    let toks = tokenise(&folded);
    if toks.is_empty() || toks.len() > 40 {
        return None;
    }
    parse_numeric(&toks)
        .or_else(|| parse_month_name(&toks))
        .or_else(|| parse_bare_year(&toks))
}

/// The effective date of a claim, first available wins: the event date from
/// the `DATE` span, the document's publication date, the time the document
/// was first fetched.
#[must_use]
pub fn effective_date(
    event: Option<PartialDate>,
    published_at: Option<OffsetDateTime>,
    first_seen_at: OffsetDateTime,
) -> (Date, DatePrecision, EffectiveSource) {
    if let Some(e) = event {
        if e.precision != DatePrecision::Unknown {
            return (e.date, e.precision, EffectiveSource::Event);
        }
    }
    if let Some(p) = published_at {
        return (p.date(), DatePrecision::Day, EffectiveSource::Published);
    }
    (
        first_seen_at.date(),
        DatePrecision::Day,
        EffectiveSource::FirstSeen,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::{date, datetime};

    fn d(s: &str) -> Option<String> {
        parse_date(s).map(|p| p.display())
    }

    #[test]
    fn iso_and_numeric() {
        assert_eq!(d("2004-03-17").as_deref(), Some("2004-03-17"));
        assert_eq!(d("2004-03").as_deref(), Some("2004-03"));
        assert_eq!(d("17.03.2004").as_deref(), Some("2004-03-17"));
        assert_eq!(d("am 3.4.2004").as_deref(), Some("2004-04-03"));
        assert_eq!(d("17/03/2004").as_deref(), Some("2004-03-17"));
        assert_eq!(d("03/17/2004").as_deref(), Some("2004-03-17"));
        assert_eq!(d("03/04/2004").as_deref(), Some("2004"));
        assert_eq!(d("03.2004").as_deref(), Some("2004-03"));
        assert_eq!(d("31.02.2004").as_deref(), Some("2004"));
    }

    #[test]
    fn bare_years_and_decades() {
        assert_eq!(d("2004").as_deref(), Some("2004"));
        assert_eq!(d("in 1994").as_deref(), Some("1994"));
        assert_eq!(d("w 2004 r.").as_deref(), Some("2004"));
        assert_eq!(d("в 2004г.").as_deref(), Some("2004"));
        assert_eq!(d("the 1990s"), None);
        assert_eq!(d("1990-е годы"), None);
        assert_eq!(d("90er"), None);
        assert_eq!(d("12345"), None);
        assert_eq!(d("1488"), None);
        assert_eq!(d("yesterday"), None);
        assert_eq!(d(""), None);
    }

    #[test]
    fn month_names_per_language() {
        let cases: &[(&str, &str)] = &[
            ("17 March 2004", "2004-03-17"),
            ("March 17th, 2004", "2004-03-17"),
            ("March 2004", "2004-03"),
            ("Sept. 2011", "2011-09"),
            ("the 5th of May 1999", "1999-05-05"),
            ("17. März 2004", "2004-03-17"),
            ("im Dezember 1998", "1998-12"),
            ("17 marca 2004 r.", "2004-03-17"),
            ("w październiku 2004", "2004-10"),
            ("marzec 2004", "2004-03"),
            ("5 мая 2004 года", "2004-05-05"),
            ("в декабре 1999", "1999"),
            ("декабрь 1999", "1999-12"),
            ("12 липня 2015 р.", "2015-07-12"),
            ("3. tammikuuta 2010", "2010-01-03"),
            ("den 4 augusti 2007", "2007-08-04"),
            ("12. desember 2001", "2001-12-12"),
            ("le 14 juillet 2003", "2003-07-14"),
            ("août 2003", "2003-08"),
            ("5 de mayo de 2004", "2004-05-05"),
            ("10 de março de 2001", "2001-03-10"),
            ("2 giugno 1996", "1996-06-02"),
            ("17 Μαρτίου 2004", "2004-03-17"),
            ("Ιανουάριος 2012", "2012-01"),
        ];
        for (input, expected) in cases {
            assert_eq!(d(input).as_deref(), Some(*expected), "input: {input}");
        }
    }

    #[test]
    fn impossible_days_fall_back() {
        assert_eq!(d("31 June 2004").as_deref(), Some("2004-06"));
        assert_eq!(d("May 2004, track 17").as_deref(), Some("2004-05"));
    }

    #[test]
    fn effective_date_order() {
        let first_seen = datetime!(2027-01-02 10:00 UTC);
        let published = datetime!(2015-06-07 08:00 UTC);
        let event = PartialDate::year(2009);
        assert_eq!(
            effective_date(event, Some(published), first_seen),
            (
                date!(2009 - 01 - 01),
                DatePrecision::Year,
                EffectiveSource::Event
            )
        );
        assert_eq!(
            effective_date(None, Some(published), first_seen),
            (
                date!(2015 - 06 - 07),
                DatePrecision::Day,
                EffectiveSource::Published
            )
        );
        assert_eq!(
            effective_date(None, None, first_seen),
            (
                date!(2027 - 01 - 02),
                DatePrecision::Day,
                EffectiveSource::FirstSeen
            )
        );
    }
}

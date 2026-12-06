//! Latin transliteration keys for names written in Cyrillic or Greek, and
//! diacritic folding for Latin names.
//!
//! The key is not a display form. It is stored as an alias of kind
//! `transliteration` so that "Темнозорь" is found as "temnozor" in Latin
//! text, and it is one of the exact blocking keys of entity resolution.

use unicode_normalization::UnicodeNormalization;

fn cyrillic(c: char) -> Option<&'static str> {
    Some(match c {
        'а' => "a",
        'б' => "b",
        'в' => "v",
        'г' => "g",
        'ґ' => "g",
        'д' => "d",
        'е' | 'э' | 'є' => "e",
        'ё' => "e",
        'ж' => "zh",
        'з' => "z",
        'и' | 'і' | 'ї' => "i",
        'й' => "y",
        'к' => "k",
        'л' => "l",
        'м' => "m",
        'н' => "n",
        'о' => "o",
        'п' => "p",
        'р' => "r",
        'с' => "s",
        'т' => "t",
        'у' | 'ў' => "u",
        'ф' => "f",
        'х' => "kh",
        'ц' => "ts",
        'ч' => "ch",
        'ш' => "sh",
        'щ' => "shch",
        'ъ' | 'ь' => "",
        'ы' => "y",
        'ю' => "yu",
        'я' => "ya",
        'ђ' => "dj",
        'ј' => "j",
        'љ' => "lj",
        'њ' => "nj",
        'ћ' => "c",
        'џ' => "dz",
        _ => return None,
    })
}

fn greek(c: char) -> Option<&'static str> {
    Some(match c {
        'α' | 'ά' => "a",
        'β' => "v",
        'γ' => "g",
        'δ' => "d",
        'ε' | 'έ' => "e",
        'ζ' => "z",
        'η' | 'ή' => "i",
        'θ' => "th",
        'ι' | 'ί' | 'ϊ' | 'ΐ' => "i",
        'κ' => "k",
        'λ' => "l",
        'μ' => "m",
        'ν' => "n",
        'ξ' => "x",
        'ο' | 'ό' => "o",
        'π' => "p",
        'ρ' => "r",
        'σ' | 'ς' => "s",
        'τ' => "t",
        'υ' | 'ύ' | 'ϋ' | 'ΰ' => "y",
        'φ' => "f",
        'χ' => "ch",
        'ψ' => "ps",
        'ω' | 'ώ' => "o",
        _ => return None,
    })
}

fn latin_special(c: char) -> Option<&'static str> {
    Some(match c {
        'ß' => "ss",
        'æ' => "ae",
        'œ' => "oe",
        'ø' => "o",
        'đ' | 'ð' => "d",
        'ł' => "l",
        'þ' => "th",
        'ı' => "i",
        _ => return None,
    })
}

fn is_combining(c: char) -> bool {
    matches!(u32::from(c), 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}

/// Lower-case ASCII-ish key of a name: Cyrillic and Greek letters are
/// romanised, Latin diacritics are removed, everything else is kept.
#[must_use]
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().flat_map(char::to_lowercase) {
        if let Some(r) = cyrillic(c)
            .or_else(|| greek(c))
            .or_else(|| latin_special(c))
        {
            out.push_str(r);
            continue;
        }
        if c.is_ascii() {
            out.push(c);
            continue;
        }
        for d in std::iter::once(c).nfd() {
            if !is_combining(d) {
                out.push(d);
            }
        }
    }
    out
}

/// The transliteration of a name, when it has one that differs from the
/// name itself and is at least three characters long.
#[must_use]
pub fn transliteration(name: &str) -> Option<String> {
    let folded = fold(name);
    let folded = folded.trim();
    if folded.chars().count() < 3 || !folded.is_ascii() {
        return None;
    }
    if folded == name.to_lowercase().trim() {
        return None;
    }
    Some(folded.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cyrillic_and_greek() {
        assert_eq!(fold("Темнозорь"), "temnozor");
        assert_eq!(fold("Ψυχή"), "psychi");
        assert_eq!(transliteration("Темнозорь").as_deref(), Some("temnozor"));
    }

    #[test]
    fn latin_diacritics() {
        assert_eq!(fold("Mgła"), "mgla");
        assert_eq!(fold("Motörhead"), "motorhead");
        assert_eq!(transliteration("Mgła").as_deref(), Some("mgla"));
        assert_eq!(transliteration("Darkthrone"), None);
        assert_eq!(transliteration("日本"), None);
    }
}

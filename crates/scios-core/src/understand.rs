//! Reading a search the way a scientist means it: "critical temperature above
//! 77 K, reproduced" is a quantity, a range and an evidence level.

use serde::{Deserialize, Serialize};

use crate::model::EvidenceLevel;
use crate::quantity::parse_unit;

/// Values from `min` to `max`, in `unit`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Range {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    /// `None` when the search didn't name one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Understood {
    /// The search without the parts below.
    pub words: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<Range>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<EvidenceLevel>,
}

enum Bound {
    Above,
    Below,
    Near,
    Between,
}

/// "77", "77K", "1.5e3". The rest of the word is a unit.
fn number(word: &str) -> Option<(f64, &str)> {
    let text = word.trim_end_matches([',', ';', '?', '.']);
    let mut ends: Vec<usize> = text.char_indices().map(|(i, _)| i).skip(1).collect();
    ends.push(text.len());
    let end = ends.into_iter().rev().find(|e| {
        let head = &text[..*e];
        head.ends_with(|c: char| c.is_ascii_digit()) && head.replace('−', "-").parse::<f64>().is_ok_and(f64::is_finite)
    })?;
    Some((text[..end].replace('−', "-").parse().ok()?, &text[end..]))
}

/// A number with an optional unit, and how many words that took.
fn quantity(words: &[&str]) -> Option<(f64, Option<String>, usize)> {
    let (value, rest) = number(words.first()?)?;
    let known = |u: &str| (!u.is_empty() && parse_unit(u).is_some()).then(|| u.to_string());
    if !rest.is_empty() {
        return Some((value, Some(known(rest)?), 1));
    }
    let next = words.get(1).map(|w| w.trim_end_matches([',', ';', '?', '.']));
    // A comma after the number means the next word isn't its unit.
    match next.filter(|_| !words[0].ends_with([',', ';'])).and_then(known) {
        Some(unit) => Some((value, Some(unit), 2)),
        None => Some((value, None, 1)),
    }
}

fn operator(words: &[&str]) -> Option<(Bound, usize)> {
    let word = |i: usize| words.get(i).map(|w| w.to_lowercase()).unwrap_or_default();
    let (first, second) = (word(0), word(1));
    Some(match (first.as_str(), second.as_str()) {
        ("greater" | "more" | "higher" | "larger" | "bigger", "than") | ("at", "least") => (Bound::Above, 2),
        ("less" | "lower" | "smaller" | "fewer", "than") | ("at", "most") => (Bound::Below, 2),
        ("above" | "over" | "exceeding" | ">" | ">=" | "≥", _) => (Bound::Above, 1),
        ("below" | "under" | "<" | "<=" | "≤", _) => (Bound::Below, 1),
        ("near" | "around" | "about" | "≈" | "~", _) => (Bound::Near, 1),
        ("between", _) => (Bound::Between, 1),
        _ => return None,
    })
}

fn range(words: &[&str]) -> Option<(Range, usize)> {
    let (bound, skip) = operator(words)?;
    let (value, unit, used) = quantity(&words[skip..])?;
    let mut taken = skip + used;
    let (min, max, unit) = match bound {
        Bound::Above => (Some(value), None, unit),
        Bound::Below => (None, Some(value), unit),
        Bound::Near => (Some(value - 0.05 * value.abs()), Some(value + 0.05 * value.abs()), unit),
        Bound::Between => {
            if !matches!(words.get(taken).map(|w| w.to_lowercase()).as_deref(), Some("and" | "to" | "-")) {
                return None;
            }
            let (other, second_unit, used) = quantity(&words[taken + 1..])?;
            taken += 1 + used;
            // "between 70 and 75 km/s/Mpc" names the unit once. Two different
            // units would need converting, so don't guess.
            if unit.is_some() && second_unit.is_some() && unit != second_unit {
                return None;
            }
            (Some(value.min(other)), Some(value.max(other)), second_unit.or(unit))
        }
    };
    Some((Range { min, max, unit }, taken))
}

pub fn understand(text: &str) -> Understood {
    let spaced = space_operators(text);
    let words: Vec<&str> = spaced.split_whitespace().collect();
    let found = (0..words.len()).find_map(|i| Some((i, range(&words[i..])?)));
    let Some((at, (range, used))) = found else {
        return Understood { words: text.trim().to_string(), ..Default::default() };
    };
    let mut kept: Vec<&str> = words[..at].iter().chain(&words[at + used..]).copied().collect();
    // Evidence words are ordinary words, so they only filter next to a range.
    let level = |w: &str| {
        EvidenceLevel::parse(&w.trim_matches([',', '.', ';', '?']).to_lowercase()).filter(|e| *e != EvidenceLevel::Retracted)
    };
    let evidence = kept.iter().find_map(|w| level(w));
    if evidence.is_some() {
        kept.retain(|w| level(w).is_none());
    }
    Understood { words: kept.join(" ").trim_matches([',', ' ']).to_string(), range: Some(range), evidence }
}

/// ">77" and "> 77" are the same.
fn space_operators(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if matches!(c, '>' | '<' | '≥' | '≤' | '≈' | '~') {
            out.push(' ');
            out.push(c);
            if chars.peek() == Some(&'=') {
                out.push('=');
                chars.next();
            }
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(text: &str) -> (String, Option<f64>, Option<f64>, Option<String>, Option<EvidenceLevel>) {
        let u = understand(text);
        let r = u.range.unwrap_or(Range { min: None, max: None, unit: None });
        (u.words, r.min, r.max, r.unit, u.evidence)
    }

    #[test]
    fn quantities_ranges_and_evidence() {
        let k = || Some("K".to_string());
        assert_eq!(
            range("critical temperature above 77 K, reproduced"),
            ("critical temperature".into(), Some(77.0), None, k(), Some(EvidenceLevel::Reproduced))
        );
        assert_eq!(range("Tc >77K"), ("Tc".into(), Some(77.0), None, k(), None));
        assert_eq!(range("Tc >= 1.5e2 K"), ("Tc".into(), Some(150.0), None, k(), None));
        assert_eq!(
            range("hubble constant between 75 and 70 km/s/Mpc"),
            ("hubble constant".into(), Some(70.0), Some(75.0), Some("km/s/Mpc".into()), None)
        );
        assert_eq!(range("mass less than 5, disputed"), ("mass".into(), None, Some(5.0), None, Some(EvidenceLevel::Disputed)));
    }

    #[test]
    fn ordinary_searches_are_left_alone() {
        for text in ["results above the threshold", "is it reproduced", "between two layers", "0.593", "above", ">", "over 9000 parsnips?"] {
            let u = understand(text);
            if text.contains("9000") {
                assert_eq!((u.words.as_str(), u.range.unwrap().unit), ("parsnips?", None));
            } else {
                assert_eq!((u.words.as_str(), u.range), (text, None));
            }
        }
    }
}

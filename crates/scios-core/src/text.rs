//! Words, for search: the same folding on both sides, so what is typed finds
//! what was written however either was spelled.

use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

const GREEK: &[(char, &str)] = &[
    ('α', "alpha"), ('β', "beta"), ('γ', "gamma"), ('δ', "delta"), ('ε', "epsilon"), ('ζ', "zeta"),
    ('η', "eta"), ('θ', "theta"), ('ι', "iota"), ('κ', "kappa"), ('λ', "lambda"), ('μ', "mu"),
    ('ν', "nu"), ('ξ', "xi"), ('π', "pi"), ('ρ', "rho"), ('σ', "sigma"), ('ς', "sigma"), ('τ', "tau"),
    ('υ', "upsilon"), ('φ', "phi"), ('χ', "chi"), ('ψ', "psi"), ('ω', "omega"),
];

/// Lower case, no accents, plain digits (`H₀` → `h0`), Greek spelled out as its
/// own word (`ΛCDM` → `lambda cdm`).
pub fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.nfkd().filter(|c| !is_combining_mark(*c)).flat_map(char::to_lowercase) {
        match GREEK.iter().find(|(g, _)| *g == c) {
            Some((_, name)) => {
                out.push(' ');
                out.push_str(name);
                out.push(' ');
            }
            None => out.push(c),
        }
    }
    out
}

/// Runs of letters and digits in folded text.
pub fn words(folded: &str) -> impl Iterator<Item = &str> {
    folded.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty())
}

/// Insertions, deletions, substitutions and swapped neighbours, up to `limit`.
pub fn edit_distance(a: &str, b: &str, limit: usize) -> Option<usize> {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.len().abs_diff(b.len()) > limit {
        return None;
    }
    let mut before: Vec<usize> = Vec::new();
    let mut last: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut row = vec![i];
        for j in 1..=b.len() {
            let same = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (last[j] + 1).min(row[j - 1] + 1).min(last[j - 1] + same);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(before[j - 2] + 1);
            }
            row.push(best);
        }
        if row.iter().all(|d| *d > limit) {
            return None;
        }
        before = std::mem::replace(&mut last, row);
    }
    last.last().copied().filter(|d| *d <= limit)
}

/// Abbreviations a text defines, as `(short, long)`: "cosmic microwave
/// background (CMB)" or "CMB (cosmic microwave background)". The method of
/// Schwartz and Hearst (2003): the short form's letters must appear in order in
/// the words before it, the first one at the start of a word.
pub fn abbreviations(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (open, _) in text.match_indices('(') {
        let Some(len) = text[open..].find(')') else { break };
        let inside = text[open + 1..open + len].split([',', ';']).next().unwrap_or("").trim();
        let before: Vec<&str> = text[..open].split(['.', ';', ',', '(', ')']).next_back().unwrap_or("").split_whitespace().collect();
        let found = if is_short_form(inside) {
            let window = before.len().saturating_sub((inside.len() + 5).min(inside.len() * 2));
            long_form(inside, &before[window..]).map(|long| (inside, long))
        } else {
            before.last().filter(|s| is_short_form(s)).and_then(|short| {
                let words: Vec<&str> = inside.split_whitespace().collect();
                let same_start = fold(inside).chars().next() == fold(short).chars().next();
                let fits = same_start && words.len() <= 2 * short.len() && long_form(short, &words).is_some();
                fits.then(|| (*short, inside.to_string()))
            })
        };
        if let Some((short, long)) = found {
            let clean = |s: &str| words(&fold(s)).collect::<Vec<_>>().join(" ");
            out.push((clean(short), clean(&long)));
        }
    }
    out.retain(|(short, long)| !short.is_empty() && short != long && long.contains(' '));
    out
}

fn is_short_form(s: &str) -> bool {
    (2..=10).contains(&s.chars().count())
        && !s.contains(' ')
        && s.chars().filter(|c| c.is_uppercase()).count() >= 2
}

fn long_form(short: &str, words: &[&str]) -> Option<String> {
    let text: Vec<char> = words.join(" ").chars().collect();
    let letters: Vec<char> = short.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect();
    let mut at = text.len();
    for (n, letter) in letters.iter().enumerate().rev() {
        loop {
            at = at.checked_sub(1)?;
            let starts_word = at == 0 || !text[at - 1].is_alphanumeric();
            if text[at].to_lowercase().next() == Some(*letter) && (n > 0 || starts_word) {
                break;
            }
        }
    }
    Some(text[at..].iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folding_meets_in_the_middle() {
        assert_eq!(fold("H₀"), "h0");
        assert_eq!(fold("Schrödinger"), "schrodinger");
        assert_eq!(words(&fold("ΛCDM")).collect::<Vec<_>>(), ["lambda", "cdm"]);
        assert_eq!(words(&fold("σ8, 77.4 km")).collect::<Vec<_>>(), ["sigma", "8", "77", "4", "km"]);
    }

    #[test]
    fn typos_are_near_and_other_words_are_not() {
        assert_eq!(edit_distance("treshold", "threshold", 2), Some(1));
        assert_eq!(edit_distance("hubbel", "hubble", 1), Some(1));
        assert_eq!(edit_distance("lattice", "matter", 2), None);
        assert_eq!(edit_distance("", "ab", 2), Some(2));
    }

    #[test]
    fn abbreviations_come_from_the_text() {
        let found = abbreviations("We use the cosmic microwave background (CMB), and TRGB (tip of the red giant branch) stars (see Fig. 2). A value (77 K) is not one.");
        assert_eq!(
            found,
            [("cmb".into(), "cosmic microwave background".into()), ("trgb".into(), "tip of the red giant branch".into())]
        );
        assert!(abbreviations("(").is_empty());
        assert!(abbreviations("é (ÉÀ) ) (").is_empty());
    }
}

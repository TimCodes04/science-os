//! Units and measurement comparison.
//!
//! Two numbers are only compared when they are the same metric, in the same
//! physical dimension, under parameters that don't contradict each other.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::model::{Bound, Measurement};

/// Exponents of m, kg, s, A, K, mol, cd.
type Dimension = [i8; 7];

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedUnit {
    pub scale: f64,
    pub offset: f64,
    pub dimension: Dimension,
}

const NONE: Dimension = [0; 7];

/// (symbol, factor to SI, dimension, accepts SI prefixes)
const UNITS: &[(&str, f64, Dimension, bool)] = &[
    ("m", 1.0, [1, 0, 0, 0, 0, 0, 0], true),
    ("g", 1e-3, [0, 1, 0, 0, 0, 0, 0], true),
    ("s", 1.0, [0, 0, 1, 0, 0, 0, 0], true),
    ("A", 1.0, [0, 0, 0, 1, 0, 0, 0], true),
    ("K", 1.0, [0, 0, 0, 0, 1, 0, 0], true),
    ("mol", 1.0, [0, 0, 0, 0, 0, 1, 0], true),
    ("cd", 1.0, [0, 0, 0, 0, 0, 0, 1], true),
    ("Hz", 1.0, [0, 0, -1, 0, 0, 0, 0], true),
    ("N", 1.0, [1, 1, -2, 0, 0, 0, 0], true),
    ("Pa", 1.0, [-1, 1, -2, 0, 0, 0, 0], true),
    ("J", 1.0, [2, 1, -2, 0, 0, 0, 0], true),
    ("W", 1.0, [2, 1, -3, 0, 0, 0, 0], true),
    ("C", 1.0, [0, 0, 1, 1, 0, 0, 0], true),
    ("V", 1.0, [2, 1, -3, -1, 0, 0, 0], true),
    ("F", 1.0, [-2, -1, 4, 2, 0, 0, 0], true),
    ("Ohm", 1.0, [2, 1, -3, -2, 0, 0, 0], true),
    ("Ω", 1.0, [2, 1, -3, -2, 0, 0, 0], true),
    ("S", 1.0, [-2, -1, 3, 2, 0, 0, 0], true),
    ("Wb", 1.0, [2, 1, -2, -1, 0, 0, 0], true),
    ("T", 1.0, [0, 1, -2, -1, 0, 0, 0], true),
    ("H", 1.0, [2, 1, -2, -2, 0, 0, 0], true),
    ("eV", 1.602_176_634e-19, [2, 1, -2, 0, 0, 0, 0], true),
    ("bar", 1e5, [-1, 1, -2, 0, 0, 0, 0], true),
    ("L", 1e-3, [3, 0, 0, 0, 0, 0, 0], true),
    ("Da", 1.660_539_068_92e-27, [0, 1, 0, 0, 0, 0, 0], true),
    ("atm", 101_325.0, [-1, 1, -2, 0, 0, 0, 0], false),
    ("Torr", 101_325.0 / 760.0, [-1, 1, -2, 0, 0, 0, 0], true),
    ("G", 1e-4, [0, 1, -2, -1, 0, 0, 0], true),
    ("Å", 1e-10, [1, 0, 0, 0, 0, 0, 0], false),
    ("angstrom", 1e-10, [1, 0, 0, 0, 0, 0, 0], false),
    ("pc", 3.085_677_581_491_367e16, [1, 0, 0, 0, 0, 0, 0], true),
    ("au", 1.495_978_707e11, [1, 0, 0, 0, 0, 0, 0], false),
    ("yr", 31_557_600.0, [0, 0, 1, 0, 0, 0, 0], true),
    ("erg", 1e-7, [2, 1, -2, 0, 0, 0, 0], false),
    ("Jy", 1e-26, [0, 1, -2, 0, 0, 0, 0], true),
    ("sr", 1.0, NONE, false),
    ("min", 60.0, [0, 0, 1, 0, 0, 0, 0], false),
    ("h", 3600.0, [0, 0, 1, 0, 0, 0, 0], false),
    ("d", 86_400.0, [0, 0, 1, 0, 0, 0, 0], false),
    ("rad", 1.0, NONE, true),
    ("deg", std::f64::consts::PI / 180.0, NONE, false),
    ("°", std::f64::consts::PI / 180.0, NONE, false),
    ("%", 1e-2, NONE, false),
    ("percent", 1e-2, NONE, false),
    ("ppm", 1e-6, NONE, false),
    ("ppb", 1e-9, NONE, false),
    ("1", 1.0, NONE, false),
];

const PREFIXES: &[(&str, f64)] = &[
    ("da", 1e1), ("f", 1e-15), ("p", 1e-12), ("n", 1e-9), ("u", 1e-6), ("µ", 1e-6), ("μ", 1e-6),
    ("m", 1e-3), ("c", 1e-2), ("d", 1e-1), ("h", 1e2), ("k", 1e3), ("M", 1e6), ("G", 1e9),
    ("T", 1e12), ("P", 1e15), ("a", 1e-18),
];

fn atom(symbol: &str) -> Option<(f64, Dimension)> {
    if let Some((_, f, d, _)) = UNITS.iter().find(|(s, ..)| *s == symbol) {
        return Some((*f, *d));
    }
    PREFIXES.iter().find_map(|(prefix, factor)| {
        let rest = symbol.strip_prefix(prefix)?;
        let (_, f, d, _) = UNITS.iter().find(|(s, _, _, ok)| *ok && *s == rest)?;
        Some((factor * f, *d))
    })
}

/// Parse `Ohm*cm`, `Ω·cm`, `m/s`, `J/(mol*K)` is not supported: write `J/mol/K`.
/// Everything after a `/` up to the next operator is divided.
pub fn parse_unit(text: &str) -> Option<ParsedUnit> {
    let text = text.trim();
    if text.is_empty() || text == "dimensionless" {
        return Some(ParsedUnit { scale: 1.0, offset: 0.0, dimension: NONE });
    }
    if matches!(text, "°C" | "degC" | "celsius") {
        return Some(ParsedUnit { scale: 1.0, offset: 273.15, dimension: [0, 0, 0, 0, 1, 0, 0] });
    }
    let mut scale = 1.0;
    let mut dimension = NONE;
    let mut sign = 1i8;
    let mut rest = text;
    loop {
        let end = rest
            .char_indices()
            .find(|(_, c)| matches!(c, '*' | '·' | '⋅' | '/' | ' '))
            .map(|(i, _)| i)
            .unwrap_or(rest.len());
        let token = &rest[..end];
        if token.is_empty() {
            return None;
        }
        let (symbol, power) = split_power(token)?;
        let (factor, dims) = atom(symbol)?;
        let exponent = sign.checked_mul(power)?;
        scale *= factor.powi(exponent.into());
        for (total, d) in dimension.iter_mut().zip(dims) {
            *total = total.checked_add(d.checked_mul(exponent)?)?;
        }
        let Some(op) = rest[end..].chars().next() else { break };
        sign = if op == '/' { -1 } else { 1 };
        rest = rest[end + op.len_utf8()..].trim_start();
    }
    Some(ParsedUnit { scale, offset: 0.0, dimension })
}

fn split_power(token: &str) -> Option<(&str, i8)> {
    if let Some((base, exp)) = token.split_once('^') {
        return Some((base, exp.parse().ok()?));
    }
    for (suffix, power) in [("⁻¹", -1), ("⁻²", -2), ("⁻³", -3), ("²", 2), ("³", 3)] {
        if let Some(base) = token.strip_suffix(suffix) {
            return Some((base, power));
        }
    }
    let digits = token.len() - token.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    if digits > 0 && digits < token.len() {
        let (base, exp) = token.split_at(token.len() - digits);
        if let Some(base) = base.strip_suffix('-') {
            return Some((base, exp.parse::<i8>().ok()?.checked_neg()?));
        }
        return Some((base, exp.parse().ok()?));
    }
    Some((token, 1))
}

/// Normalised metric or subject name: case, spaces, `_` and `-` don't matter.
pub fn normalize_name(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || c == '_' || c == '-')
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join("_")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Agreement {
    /// Within 2σ, or a limit that doesn't exclude the value.
    Consistent,
    /// Between 2σ and 3σ.
    Tension,
    /// At least 3σ apart, or limits that exclude each other.
    Conflict,
    /// The values differ but no uncertainty was reported, so nobody can say.
    Undetermined,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Comparison {
    pub agreement: Agreement,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sigma: Option<f64>,
    pub detail: String,
}

struct Si {
    value: f64,
    /// Upward and downward error.
    plus: Option<f64>,
    minus: Option<f64>,
}

impl Si {
    /// The error on the side facing `other`.
    fn towards(&self, other: f64) -> Option<f64> {
        if other >= self.value { self.plus } else { self.minus }
    }
}

/// Total error upwards and downwards, in the measurement's own unit.
pub fn total_errors(m: &Measurement) -> (Option<f64>, Option<f64>) {
    let total = |statistical: Option<f64>| match (statistical, m.systematic) {
        (None, None) => None,
        (a, b) => Some(a.unwrap_or(0.0).hypot(b.unwrap_or(0.0))),
    };
    (total(m.uncertainty), total(m.uncertainty_minus.or(m.uncertainty)))
}

fn to_si(m: &Measurement, unit: &ParsedUnit) -> Si {
    let (plus, minus) = total_errors(m);
    Si {
        value: m.value * unit.scale + unit.offset,
        plus: plus.map(|e| e * unit.scale),
        minus: minus.map(|e| e * unit.scale),
    }
}

/// The scale a unit is stored on: its SI dimension, or its own name when it is
/// specific to a field. Values on different scales are never compared.
pub fn scale_of(unit: &str) -> (String, ParsedUnit) {
    match parse_unit(unit) {
        Some(u) => (u.dimension.map(|d| d.to_string()).join(","), u),
        None => (unit.trim().to_string(), ParsedUnit { scale: 1.0, offset: 0.0, dimension: NONE }),
    }
}

/// Value, upward and downward error of `m` in another unit of the same kind.
pub fn in_unit(m: &Measurement, unit: &str) -> Option<(f64, Option<f64>, Option<f64>)> {
    let ((from_scale, from), (to_scale, to)) = (scale_of(&m.unit), scale_of(unit));
    if from_scale != to_scale {
        return None;
    }
    let (plus, minus) = total_errors(m);
    if from == to {
        return Some((m.value, plus, minus));
    }
    let factor = from.scale / to.scale;
    let value = (m.value * from.scale + from.offset - to.offset) / to.scale;
    Some((value, plus.map(|e| e * factor), minus.map(|e| e * factor)))
}

fn parameters_compatible(a: &Measurement, b: &Measurement) -> bool {
    a.parameters.iter().all(|pa| {
        b.parameters
            .iter()
            .filter(|pb| normalize_name(&pa.name) == normalize_name(&pb.name))
            .all(|pb| match (parse_unit(&pa.unit), parse_unit(&pb.unit)) {
                (Some(ua), Some(ub)) if ua.dimension == ub.dimension => {
                    let (x, y) = (pa.value * ua.scale + ua.offset, pb.value * ub.scale + ub.offset);
                    (x - y).abs() <= 0.01 * x.abs().max(y.abs())
                }
                _ => pa.unit == pb.unit && pa.value == pb.value,
            })
    })
}

/// Compare two measurements of the same thing. `None` if they aren't comparable.
/// The caller decides whether the *subject* is the same.
pub fn compare(a: &Measurement, b: &Measurement) -> Option<Comparison> {
    if normalize_name(&a.metric) != normalize_name(&b.metric) || !parameters_compatible(a, b) {
        return None;
    }
    let (ua, ub) = match (parse_unit(&a.unit), parse_unit(&b.unit)) {
        (Some(x), Some(y)) if x.dimension == y.dimension => (x, y),
        // A field-specific unit such as "S-index" still compares with itself.
        (None, None) if a.unit.trim() == b.unit.trim() => {
            let raw = ParsedUnit { scale: 1.0, offset: 0.0, dimension: NONE };
            (raw.clone(), raw)
        }
        _ => return None,
    };
    let (x, y) = (to_si(a, &ua), to_si(b, &ub));
    Some(match (a.bound, b.bound) {
        (Bound::Point, Bound::Point) => compare_points(&x, &y),
        (Bound::UpperLimit, Bound::LowerLimit) => compare_limits(x.value, y.value),
        (Bound::LowerLimit, Bound::UpperLimit) => compare_limits(y.value, x.value),
        (Bound::Point, limit) => compare_point_to_limit(&x, y.value, limit),
        (limit, Bound::Point) => compare_point_to_limit(&y, x.value, limit),
        _ => Comparison {
            agreement: Agreement::Consistent,
            sigma: None,
            detail: "both are limits on the same side".to_string(),
        },
    })
}

fn grade(sigma: f64) -> Agreement {
    if sigma >= 3.0 {
        Agreement::Conflict
    } else if sigma >= 2.0 {
        Agreement::Tension
    } else {
        Agreement::Consistent
    }
}

fn compare_points(x: &Si, y: &Si) -> Comparison {
    let diff = (x.value - y.value).abs();
    let size = x.value.abs().max(y.value.abs());
    if diff <= 1e-9 * size {
        return Comparison {
            agreement: Agreement::Consistent,
            sigma: Some(0.0),
            detail: "values are equal".to_string(),
        };
    }
    let combined = match (x.towards(y.value), y.towards(x.value)) {
        (Some(a), Some(b)) => a.hypot(b),
        _ => 0.0,
    };
    if combined <= 0.0 {
        return Comparison {
            agreement: Agreement::Undetermined,
            sigma: None,
            detail: format!(
                "values differ by {:.3}% but at least one has no uncertainty",
                100.0 * diff / size
            ),
        };
    }
    let sigma = diff / combined;
    Comparison {
        agreement: grade(sigma),
        sigma: Some(sigma),
        detail: format!("{sigma:.1}σ apart"),
    }
}

fn compare_limits(upper: f64, lower: f64) -> Comparison {
    let conflict = upper < lower;
    Comparison {
        agreement: if conflict { Agreement::Conflict } else { Agreement::Consistent },
        sigma: None,
        detail: if conflict {
            "the upper limit is below the other's lower limit".to_string()
        } else {
            "the limits overlap".to_string()
        },
    }
}

fn compare_point_to_limit(point: &Si, limit: f64, bound: Bound) -> Comparison {
    let excess = match bound {
        Bound::UpperLimit => point.value - limit,
        _ => limit - point.value,
    };
    if excess <= 0.0 {
        return Comparison {
            agreement: Agreement::Consistent,
            sigma: None,
            detail: "the value is inside the limit".to_string(),
        };
    }
    match point.towards(limit).filter(|s| *s > 0.0) {
        Some(s) => Comparison {
            agreement: grade(excess / s),
            sigma: Some(excess / s),
            detail: format!("the value is {:.1}σ beyond the limit", excess / s),
        },
        None => Comparison {
            agreement: Agreement::Undetermined,
            sigma: None,
            detail: "the value is beyond the limit but has no uncertainty".to_string(),
        },
    }
}

/// Worst agreement across every comparable pair, for judging a replication.
pub fn compare_sets(a: &[Measurement], b: &[Measurement]) -> Option<Comparison> {
    let rank = |c: &Comparison| match c.agreement {
        Agreement::Conflict => 3,
        Agreement::Undetermined => 2,
        Agreement::Tension => 1,
        Agreement::Consistent => 0,
    };
    a.iter()
        .flat_map(|x| b.iter().filter_map(move |y| compare(x, y)))
        .max_by_key(rank)
}

/// Problems that make a measurement meaningless rather than merely imprecise.
pub fn measurement_error(m: &Measurement) -> Option<String> {
    if m.metric.trim().is_empty() {
        return Some("measurement needs a metric".to_string());
    }
    let named: BTreeMap<&str, Option<f64>> = [
        ("uncertainty", m.uncertainty),
        ("uncertainty_minus", m.uncertainty_minus),
        ("systematic", m.systematic),
    ]
    .into();
    for (name, value) in named {
        if value.is_some_and(|v| v < 0.0) {
            return Some(format!("{name} of \"{}\" is negative", m.metric));
        }
    }
    if m.uncertainty_minus.is_some() && m.uncertainty.is_none() {
        return Some(format!("\"{}\" has a downward error but no upward one", m.metric));
    }
    if m.confidence.is_some_and(|c| !(c > 0.0 && c < 1.0)) {
        return Some(format!("confidence of \"{}\" must be between 0 and 1", m.metric));
    }
    if m.bound != Bound::Point && (m.uncertainty.is_some() || m.systematic.is_some()) {
        return Some(format!(
            "\"{}\" is a limit: give `confidence`, not an uncertainty",
            m.metric
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(value: f64, unc: Option<f64>, unit: &str) -> Measurement {
        Measurement {
            metric: "x".into(),
            value,
            uncertainty: unc,
            unit: unit.into(),
            ..Default::default()
        }
    }

    #[test]
    fn units_convert_and_reject_nonsense() {
        let close = |a: f64, b: f64| (a - b).abs() < 1e-12 * b.abs().max(1.0);
        assert!(close(parse_unit("kOhm*cm").unwrap().scale, 10.0));
        assert!(close(parse_unit("Ω·cm").unwrap().scale, 0.01));
        assert!(close(parse_unit("m/s^2").unwrap().scale, 1.0));
        assert_eq!(parse_unit("m s-1").unwrap(), parse_unit("m/s").unwrap());
        assert_eq!(parse_unit("cm⁻³").unwrap().dimension[0], -3);
        assert!(close(parse_unit("mbar").unwrap().scale, 100.0));
        // "min" is minutes, "m" metres, "mm" millimetres, "Pa" not peta-ampere.
        assert!(close(parse_unit("min").unwrap().scale, 60.0));
        assert!(close(parse_unit("mm").unwrap().scale, 1e-3));
        assert_eq!(parse_unit("Pa").unwrap().dimension[1], 1);
        for bad in ["% AUROC gap", "S-index", "m//s", "/s", "m^999", "mbar Ar"] {
            assert!(parse_unit(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn compares_across_units_and_flags_conflict() {
        let c = compare(&m(12.0, Some(1.0), "kOhm*cm"), &m(12_100.0, Some(900.0), "Ohm*cm")).unwrap();
        assert_eq!(c.agreement, Agreement::Consistent);
        let c = compare(&m(1.0, Some(0.1), "K"), &m(2.0, Some(0.1), "K")).unwrap();
        assert_eq!(c.agreement, Agreement::Conflict);
        assert!(compare(&m(1.0, None, "K"), &m(1.0, None, "s")).is_none());
        let c = compare(&m(1e6, None, "Ohm*cm"), &m(1.2e4, Some(1.5e3), "Ohm*cm")).unwrap();
        assert_eq!(c.agreement, Agreement::Undetermined);
        let c = compare(&m(26.85, Some(0.1), "degC"), &m(300.0, Some(0.1), "K")).unwrap();
        assert_eq!(c.agreement, Agreement::Consistent);
    }

    #[test]
    fn a_null_result_is_a_limit() {
        let limit = Measurement { bound: Bound::UpperLimit, ..m(2.0, None, "K") };
        assert_eq!(compare(&limit, &m(400.0, Some(10.0), "K")).unwrap().agreement, Agreement::Conflict);
        assert_eq!(compare(&limit, &m(1.0, Some(0.1), "K")).unwrap().agreement, Agreement::Consistent);
        assert!(measurement_error(&Measurement { uncertainty: Some(0.1), ..limit }).is_some());
    }

    #[test]
    fn different_parameters_are_not_a_contradiction() {
        let at = |t: f64| Measurement {
            parameters: vec![crate::model::Parameter { name: "temperature".into(), value: t, unit: "K".into() }],
            ..m(t, Some(0.01), "Ohm")
        };
        assert!(compare(&at(4.0), &at(300.0)).is_none());
        assert!(compare(&at(300.0), &at(300.5)).is_some());
    }
}

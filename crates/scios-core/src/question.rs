//! A question and the state of its answer.
//!
//! Units and links are how knowledge is stored. This is how it is read: what is
//! asked, what was measured, which answers compete, what speaks for and against
//! each, and what is still missing. Every sentence here is either quoted from a
//! signed unit or counted from the graph; nothing is interpreted.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::dossier::standing;
use crate::model::{string_enum, *};
use crate::problems::{detect_conflicts, MeasurementConflict};
use crate::quantity::{in_unit, normalize_name, Agreement};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Linked {
    pub unit: Unit,
    pub rationale: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Objection {
    pub unit: Unit,
    pub rationale: String,
    pub open: bool,
    pub replies: Vec<Linked>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Answer {
    pub unit: Unit,
    pub supports: Vec<Linked>,
    pub objections: Vec<Objection>,
}

/// One reported value, in the unit the question asks for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReportedValue {
    pub unit: Unit,
    pub measurement: Measurement,
    pub value: f64,
    pub plus: Option<f64>,
    pub minus: Option<f64>,
    /// Set when this is the same computation run again: a replication with the
    /// very same number and error. It isn't a second value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeats: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReportedValues {
    pub quantity: Quantity,
    /// Sorted by value. Includes replaced and withdrawn ones, marked by status.
    pub rows: Vec<ReportedValue>,
    /// Pairs that disagree, strongest first. Errors are assumed independent.
    pub disagreements: Vec<MeasurementConflict>,
    /// Findings that measured it, when there are too many to include them all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_of: Option<usize>,
    /// Same quantity in a unit that can't be converted to the question's.
    pub not_comparable: usize,
    /// Subjects this quantity was also measured for, which don't belong here.
    pub other_subjects: Vec<String>,
}

string_enum! {
    /// Where a question stands.
    Standing {
        Unanswered => "unanswered",
        /// One answer or set of values, nothing against it.
        Answered => "answered",
        /// Several answers are alive, or the measured values disagree.
        Competing => "competing",
        /// Its only answers have open objections.
        Contested => "contested",
        /// Proposed, but nothing admissible supports it yet.
        Proposed => "proposed",
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuestionView {
    pub question: Unit,
    /// The same question asked by others and merged into this one.
    pub merged: Vec<Unit>,
    /// Someone says these ask the same thing, but not someone who can merge them.
    pub possible_duplicates: Vec<Linked>,
    pub standing: Standing,
    /// Plain sentences, counted from the graph.
    pub summary: Vec<String>,
    pub values: Option<ReportedValues>,
    pub answers: Vec<Answer>,
    /// Arguments that cite an answer, a value or the question.
    pub arguments: Vec<Unit>,
    pub related: Vec<Unit>,
}

/// Everything around a question, collected by the store.
#[derive(Debug, Clone, Default)]
pub struct QuestionParts {
    pub question_ids: BTreeSet<String>,
    pub units: Vec<Unit>,
    pub edges: Vec<Edge>,
    pub measured: Vec<Unit>,
    /// How many findings measured the quantity, included or not.
    pub measured_total: usize,
    pub arguments: Vec<Unit>,
    pub other_subjects: Vec<String>,
}

/// Names a question's quantity goes by, normalised.
pub fn quantity_names(question: &Unit) -> BTreeSet<String> {
    let Some(q) = &question.asks else { return BTreeSet::new() };
    std::iter::once(&q.metric).chain(&question.also_called).map(|n| normalize_name(n)).collect()
}

/// Digits that matter: enough to separate the values, no more.
pub fn show_number(value: f64) -> String {
    if value != 0.0 && !(1e-3..1e6).contains(&value.abs()) {
        return format!("{value:.3e}");
    }
    let places = (3 - value.abs().max(1e-9).log10().floor() as i32).clamp(0, 6) as usize;
    let text = format!("{value:.places$}");
    if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').to_string() } else { text }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn show_unit(unit: &str) -> String {
    if unit == "1" || unit.is_empty() { String::new() } else { format!(" {unit}") }
}

impl ReportedValue {
    /// Counts as a value of its own today.
    pub fn is_current(&self) -> bool {
        self.unit.status == UnitStatus::Active && self.repeats.is_none()
    }
}

impl ReportedValues {
    fn new(question: &Unit, parts: &QuestionParts) -> Option<Self> {
        let measured = &parts.measured;
        let quantity = question.asks.clone()?;
        let names = quantity_names(question);
        let subject = normalize_name(&quantity.subject);
        let fits = |m: &Measurement| {
            names.contains(&normalize_name(&m.metric)) && m.subject.as_deref().is_some_and(|s| normalize_name(s) == subject)
        };
        let mut rows = Vec::new();
        let mut not_comparable = 0;
        let mut compared = Vec::new();
        for unit in measured.iter().filter(|u| u.kind == UnitKind::Finding) {
            let mut own: Vec<Measurement> = Vec::new();
            for m in unit.measurements.iter().filter(|m| fits(m)) {
                let Some((value, plus, minus)) = in_unit(m, &quantity.unit) else {
                    not_comparable += 1;
                    continue;
                };
                let repeats = parts
                    .edges
                    .iter()
                    .filter(|e| e.kind == EdgeKind::Replicates && e.source_id == unit.id)
                    .find(|e| {
                        measured.iter().filter(|o| o.id == e.target_id).flat_map(|o| &o.measurements).any(|o| {
                            fits(o) && (o.value, o.uncertainty, o.systematic, &o.unit) == (m.value, m.uncertainty, m.systematic, &m.unit)
                        })
                    })
                    .map(|e| e.target_id.clone());
                let again = repeats.is_some();
                rows.push(ReportedValue { unit: unit.clone(), measurement: m.clone(), value, plus, minus, repeats });
                if again {
                    continue;
                }
                // The question says these names mean the same thing.
                own.push(Measurement { metric: quantity.metric.clone(), ..m.clone() });
            }
            if !own.is_empty() {
                let mut unit = unit.clone();
                unit.content.measurements = own;
                compared.push(unit);
            }
        }
        rows.sort_by(|a, b| a.value.total_cmp(&b.value).then(a.unit.id.cmp(&b.unit.id)));
        Some(Self {
            disagreements: detect_conflicts(&compared),
            quantity,
            rows,
            latest_of: (parts.measured_total > measured.len()).then_some(parts.measured_total),
            not_comparable,
            other_subjects: parts.other_subjects.clone(),
        })
    }

    fn current(&self) -> impl Iterator<Item = &ReportedValue> {
        self.rows.iter().filter(|r| r.is_current())
    }

    fn disagree(&self) -> bool {
        self.disagreements.iter().any(|d| d.comparison.agreement == Agreement::Conflict)
    }

    fn summary(&self) -> Vec<String> {
        let points: Vec<&ReportedValue> = self.current().filter(|r| r.measurement.bound == Bound::Point).collect();
        let limits: Vec<&ReportedValue> = self.current().filter(|r| r.measurement.bound != Bound::Point).collect();
        let unit = show_unit(&self.quantity.unit);
        let mut out = Vec::new();
        match points.as_slice() {
            [] if limits.is_empty() => out.push("Nobody has published a value yet.".to_string()),
            [] => out.push("No value yet, only limits.".to_string()),
            [only] => out.push(format!("One value: {}{unit}.", show_number(only.value))),
            [first, .., last] => {
                let papers: BTreeSet<&str> = points.iter().map(|r| r.unit.id.as_str()).collect();
                out.push(format!(
                    "{} from {}, between {} and {}{unit}.",
                    plural(points.len(), "value", "values"),
                    plural(papers.len(), "finding", "findings"),
                    show_number(first.value),
                    show_number(last.value)
                ));
            }
        }
        match limits.as_slice() {
            [] => {}
            [only] => {
                let side = if only.measurement.bound == Bound::UpperLimit { "below" } else { "above" };
                out.push(format!("One limit: {side} {}{unit}.", show_number(only.value)));
            }
            many => out.push(format!("{} limits.", many.len())),
        }
        if let Some(total) = self.latest_of {
            out.push(format!("Only the latest of {total} findings are included."));
        }
        if let Some(worst) = self.disagreements.iter().find(|d| d.comparison.agreement == Agreement::Conflict) {
            out.push(match worst.comparison.sigma {
                Some(sigma) => format!("They don't all agree. The strongest disagreement is {sigma:.1}σ."),
                None => "They don't all agree.".to_string(),
            });
        } else if points.len() > 1 && self.disagreements.is_empty() {
            out.push("All of them agree within 2σ.".to_string());
        } else if let Some(sigma) = self.disagreements.iter().filter_map(|d| d.comparison.sigma).reduce(f64::max) {
            out.push(format!("Some are in tension, by up to {sigma:.1}σ."));
        }
        out
    }
}

pub fn build_question(question: &Unit, parts: &QuestionParts) -> QuestionView {
    let units: BTreeMap<&str, &Unit> = parts.units.iter().map(|u| (u.id.as_str(), u)).collect();
    let into = |id: &str, kind: EdgeKind| -> Vec<Linked> {
        let mut seen = BTreeSet::new();
        parts
            .edges
            .iter()
            .filter(|e| e.kind == kind && e.target_id == id && seen.insert(e.source_id.as_str()))
            .filter_map(|e| Some(Linked { unit: (*units.get(e.source_id.as_str())?).clone(), rationale: e.rationale.clone() }))
            .collect()
    };

    let mut answers: Vec<Answer> = Vec::new();
    for link in parts.question_ids.iter().flat_map(|q| into(q, EdgeKind::Resolves)) {
        if answers.iter().any(|a| a.unit.id == link.unit.id) {
            continue;
        }
        let objections = into(&link.unit.id, EdgeKind::Challenges)
            .into_iter()
            .map(|o| Objection {
                open: link.unit.trust.open_challenges.contains(&o.unit.id),
                replies: into(&o.unit.id, EdgeKind::Resolves).into_iter().chain(into(&o.unit.id, EdgeKind::Challenges)).collect(),
                unit: o.unit,
                rationale: o.rationale,
            })
            .collect();
        answers.push(Answer { supports: into(&link.unit.id, EdgeKind::Supports), objections, unit: link.unit });
    }
    // Whether there is evidence for it, not how much: counting papers isn't weighing them.
    answers.sort_by(|a, b| {
        let key = |a: &Answer| (standing(a.unit.status), a.supports.is_empty());
        key(a).cmp(&key(b)).then_with(|| (&a.unit.created_at, &a.unit.id).cmp(&(&b.unit.created_at, &b.unit.id)))
    });

    let values = ReportedValues::new(question, parts);
    let alive: Vec<&Answer> = answers.iter().filter(|a| standing(a.unit.status) <= 2).collect();
    let contested = |a: &&&Answer| a.unit.evidence == EvidenceLevel::Disputed;
    // A quantity's value and an explanation of it are different answers, so the
    // values decide when they are what is asked for.
    let measured = values.as_ref().filter(|v| v.current().next().is_some());
    let state = match (measured, alive.as_slice()) {
        (Some(v), _) if v.disagree() => Standing::Competing,
        (_, [_, _, ..]) => Standing::Competing,
        (_, [a]) if contested(&a) => Standing::Contested,
        (_, [a]) if a.unit.status == UnitStatus::Conjecture => Standing::Proposed,
        (None, []) => Standing::Unanswered,
        _ => Standing::Answered,
    };

    let mut summary = values.as_ref().map(ReportedValues::summary).unwrap_or_default();
    if !answers.is_empty() || values.is_none() {
        let mut text = match alive.len() {
            0 if answers.is_empty() => "Nobody has proposed an answer yet.".to_string(),
            0 => "No proposed answer is still standing.".to_string(),
            n => plural(n, "proposed answer is", "proposed answers are") + " still standing",
        };
        if !alive.is_empty() {
            match alive.iter().filter(contested).count() {
                0 => {}
                n if n == alive.len() => text.push_str(if n == 1 { ", with open objections" } else { ", all with open objections" }),
                n => text.push_str(&format!(", {n} of them with open objections")),
            }
            text.push('.');
        }
        summary.push(text);
        let fallen = answers.len() - alive.len();
        if fallen > 0 && !alive.is_empty() {
            summary.push(format!("{} been ruled out, replaced or withdrawn.", plural(fallen, "answer has", "answers have")));
        }
    }

    let mut possible_duplicates = Vec::new();
    let mut merged = Vec::new();
    let mut related: BTreeMap<&str, &Unit> = BTreeMap::new();
    for e in &parts.edges {
        let (from, to) = (parts.question_ids.contains(&e.source_id), parts.question_ids.contains(&e.target_id));
        let other = match (from, to) {
            (true, false) => &e.target_id,
            (false, true) => &e.source_id,
            _ => continue,
        };
        let Some(unit) = units.get(other.as_str()).filter(|u| u.kind == UnitKind::Problem && u.is_live()) else { continue };
        if e.kind == EdgeKind::Supersedes {
            possible_duplicates.push(Linked { unit: (*unit).clone(), rationale: e.rationale.clone() });
        } else {
            related.insert(&unit.id, unit);
        }
    }
    merged.extend(parts.question_ids.iter().filter(|id| **id != question.id).filter_map(|id| units.get(id.as_str()).map(|u| (*u).clone())));

    QuestionView {
        question: question.clone(),
        merged,
        possible_duplicates,
        standing: state,
        summary,
        values,
        answers,
        arguments: parts.arguments.iter().filter(|a| a.is_live()).cloned().collect(),
        related: related.into_values().cloned().collect(),
    }
}

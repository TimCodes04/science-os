//! Arguments: the part of a paper a graph of claims doesn't replace.
//!
//! An argument is ordered prose citing units. Rendering it looks up the current
//! state of everything cited, so the text can't quietly outlive its evidence.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::model::*;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CitedUnit {
    pub number: usize,
    pub unit: Unit,
    /// Edited or withdrawn since the argument was last updated.
    pub changed_since: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArgumentView {
    pub argument: Unit,
    pub cited: Vec<CitedUnit>,
    pub sources: Vec<SourceRef>,
    /// What a careful referee would ask about. Empty means nothing was found,
    /// not that the argument is right.
    pub concerns: Vec<String>,
}

/// `neighbours` holds every unit with an open challenge against, or evidence
/// for, something the argument cites.
pub fn render_argument(argument: &Unit, units: &BTreeMap<String, Unit>, edges: &[Edge]) -> ArgumentView {
    let mut order: Vec<&str> = Vec::new();
    for cite in argument.sections.iter().flat_map(|s| &s.cites) {
        if !order.contains(&cite.as_str()) {
            order.push(cite);
        }
    }
    let cited: Vec<CitedUnit> = order
        .iter()
        .filter_map(|id| units.get(*id))
        .enumerate()
        .map(|(i, unit)| CitedUnit {
            number: i + 1,
            unit: unit.clone(),
            changed_since: argument.cited_versions.get(&unit.id) != Some(&unit.version),
        })
        .collect();
    let ids: BTreeSet<&str> = order.iter().copied().collect();

    let mut concerns = Vec::new();
    for c in &cited {
        let title = &c.unit.title;
        if c.unit.evidence == EvidenceLevel::Retracted {
            concerns.push(format!("[{}] \"{title}\" has been retracted.", c.number));
            continue;
        }
        if c.changed_since {
            concerns.push(format!("[{}] \"{title}\" changed after this argument was written.", c.number));
        }
        for id in c.unit.trust.open_challenges.iter().filter(|id| !ids.contains(id.as_str())) {
            let name = units.get(id).map(|u| u.title.as_str()).unwrap_or(id);
            concerns.push(format!("[{}] \"{title}\" has an open challenge the argument doesn't mention: \"{name}\".", c.number));
        }
        if c.unit.kind == UnitKind::Explanation {
            // Citing what speaks for it or against it is enough: an argument may
            // name an explanation to reject it.
            let shown = edges
                .iter()
                .any(|e| matches!(e.kind, EdgeKind::Supports | EdgeKind::Challenges) && e.target_id == c.unit.id && ids.contains(e.source_id.as_str()));
            if !shown {
                concerns.push(format!("[{}] \"{title}\" is cited without any finding for or against it.", c.number));
            }
        }
    }
    let sources: BTreeSet<SourceRef> = cited
        .iter()
        .flat_map(|c| c.unit.sources.iter())
        .chain(&argument.sources)
        .map(|s| SourceRef { quote: None, locator: None, ..s.clone() })
        .collect();
    ArgumentView {
        argument: argument.clone(),
        cited,
        sources: sources.into_iter().collect(),
        concerns,
    }
}

/// Digits after the point, as written.
fn decimals(n: f64) -> usize {
    n.to_string().split_once('.').map_or(0, |(_, d)| d.len())
}

/// A number from a paper stays as published. Raw output is rounded to two
/// digits of the error: `0.592169` and `0.0011989` become `0.5922 ± 0.0012`.
fn format_with_errors(value: f64, errors: &[f64]) -> (String, Vec<String>) {
    let largest = errors.iter().copied().fold(0.0, f64::max);
    if largest <= 0.0 || !(1e-12..1e12).contains(&largest) || value.abs() >= 1e12 {
        return (value.to_string(), errors.iter().map(f64::to_string).collect());
    }
    let written = errors.iter().map(|e| decimals(*e)).max().unwrap_or(0).max(decimals(value));
    let two_digits = 1 - largest.log10().floor() as i32;
    let places = if written as i32 <= two_digits + 1 { written } else { two_digits.max(0) as usize };
    (format!("{value:.places$}"), errors.iter().map(|e| format!("{e:.places$}")).collect())
}

pub fn format_measurement(m: &Measurement) -> String {
    let relation = match m.bound {
        Bound::Point => "=",
        Bound::UpperLimit => "<",
        Bound::LowerLimit => ">",
    };
    let errors: Vec<f64> = m.uncertainty.iter().chain(&m.uncertainty_minus).chain(&m.systematic).copied().collect();
    let (value, mut errors) = format_with_errors(m.value, &errors);
    let mut text = format!("{} {relation} {value}", m.metric.replace('_', " "));
    if m.uncertainty.is_some() {
        let plus = errors.remove(0);
        text.push_str(&match m.uncertainty_minus {
            Some(_) => format!(" +{plus} −{}", errors.remove(0)),
            None => format!(" ± {plus}"),
        });
    }
    if m.systematic.is_some() {
        text.push_str(&format!(" ± {} (syst.)", errors.remove(0)));
    }
    if m.unit != "1" && !m.unit.is_empty() {
        text.push_str(&format!(" {}", m.unit));
    }
    if let Some(c) = m.confidence {
        text.push_str(&format!(" ({}% CL)", (c * 1e4).round() / 1e2));
    }
    text
}

fn author_names(unit: &Unit) -> Vec<String> {
    if unit.credits.is_empty() {
        vec![unit.author.clone()]
    } else {
        unit.credits.iter().map(|c| c.name.clone()).collect()
    }
}

/// Escape text for LaTeX. Titles and bodies are other people's input.
pub fn latex_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\textbackslash{}"),
            '&' | '%' | '$' | '#' | '_' | '{' | '}' => {
                out.push('\\');
                out.push(c);
            }
            '~' => out.push_str("\\textasciitilde{}"),
            '^' => out.push_str("\\textasciicircum{}"),
            '±' => out.push_str("$\\pm$"),
            '<' => out.push_str("$<$"),
            '>' => out.push_str("$>$"),
            'σ' => out.push_str("$\\sigma$"),
            '≈' => out.push_str("$\\approx$"),
            _ => out.push(c),
        }
    }
    out
}

impl ArgumentView {
    fn numbers(&self, cites: &[String]) -> String {
        cites
            .iter()
            .filter_map(|id| self.cited.iter().find(|c| c.unit.id == *id))
            .map(|c| format!("[{}]", c.number))
            .collect()
    }

    pub fn to_markdown(&self) -> String {
        let a = &self.argument;
        let mut md = format!("# {}\n\n{}\n\n{}\n", a.title, author_names(a).join(", "), a.body);
        for s in &a.sections {
            md.push_str(&format!("\n## {}\n\n{} {}\n", s.heading, s.text.trim_end(), self.numbers(&s.cites)));
        }
        md.push_str("\n## Evidence\n\n");
        for c in &self.cited {
            let u = &c.unit;
            md.push_str(&format!("{}. **{}** ({}, {}, {})", c.number, u.title, u.kind.as_str(), u.status.as_str(), u.evidence.as_str()));
            for m in &u.measurements {
                md.push_str(&format!("; {}", format_measurement(m)));
            }
            md.push_str(&format!(". {}. `{}` v{}\n", author_names(u).join(", "), u.id, u.version));
        }
        if !self.concerns.is_empty() {
            md.push_str("\n## Open concerns\n\n");
            for c in &self.concerns {
                md.push_str(&format!("- {c}\n"));
            }
        }
        if !self.sources.is_empty() {
            md.push_str("\n## Literature\n\n");
            for s in &self.sources {
                let title = s.title.as_deref().unwrap_or(&s.id);
                md.push_str(&format!("- {title}. {}:{} {}\n", s.scheme, s.id, s.url.as_deref().unwrap_or("")));
            }
        }
        if !a.credits.is_empty() {
            md.push_str("\n## Contributions\n\n");
            for c in &a.credits {
                let roles: Vec<String> = c.roles.iter().map(|r| r.as_str().replace('_', " ")).collect();
                md.push_str(&format!("- {}: {}\n", c.name, roles.join(", ")));
            }
        }
        md
    }

    pub fn to_latex(&self) -> String {
        let a = &self.argument;
        let e = latex_escape;
        let authors: Vec<String> = author_names(a).iter().map(|n| e(n)).collect();
        let mut tex = format!(
            "\\documentclass{{article}}\n\\usepackage[utf8]{{inputenc}}\n\\usepackage[T1]{{fontenc}}\n\\usepackage{{url}}\n\\title{{{}}}\n\\author{{{}}}\n\\begin{{document}}\n\\maketitle\n\\begin{{abstract}}\n{}\n\\end{{abstract}}\n",
            e(&a.title),
            authors.join(" \\and "),
            e(&a.body)
        );
        for s in &a.sections {
            tex.push_str(&format!("\n\\section{{{}}}\n{}", e(&s.heading), e(s.text.trim_end())));
            let keys: Vec<String> = s
                .cites
                .iter()
                .filter_map(|id| self.cited.iter().find(|c| c.unit.id == *id))
                .map(|c| format!("u{}", c.number))
                .collect();
            if !keys.is_empty() {
                tex.push_str(&format!("~\\cite{{{}}}", keys.join(",")));
            }
            tex.push('\n');
        }
        if !self.concerns.is_empty() {
            tex.push_str("\n\\section*{Open concerns}\n\\begin{itemize}\n");
            for c in &self.concerns {
                tex.push_str(&format!("\\item {{}}{}\n", e(c)));
            }
            tex.push_str("\\end{itemize}\n");
        }
        tex.push_str("\n\\begin{thebibliography}{99}\n");
        for c in &self.cited {
            let u = &c.unit;
            let values: Vec<String> = u.measurements.iter().map(|m| e(&format_measurement(m))).collect();
            tex.push_str(&format!(
                "\\bibitem{{u{}}} {}. {}. {} science-os unit \\url{{{}}}, version {}, {}, {}.\n",
                c.number,
                e(&author_names(u).join(", ")),
                e(&u.title),
                if values.is_empty() { String::new() } else { format!("{}.", values.join("; ")) },
                u.id,
                u.version,
                u.status.as_str(),
                u.evidence.as_str()
            ));
        }
        for (i, s) in self.sources.iter().enumerate() {
            tex.push_str(&format!(
                "\\bibitem{{s{}}} {}. {}:{}.\n",
                i + 1,
                e(s.title.as_deref().unwrap_or(&s.id)),
                e(&s.scheme),
                e(&s.id)
            ));
        }
        tex.push_str("\\end{thebibliography}\n\\end{document}\n");
        tex
    }

    /// Metadata for depositing the argument on Zenodo, which mints a DOI. That
    /// makes it citable in the systems that currently award credit.
    pub fn to_zenodo(&self) -> Value {
        let a = &self.argument;
        let creators: Vec<Value> = if a.credits.is_empty() {
            vec![json!({ "name": a.author })]
        } else {
            a.credits
                .iter()
                .map(|c| {
                    let mut o = json!({ "name": c.name });
                    if let Some(x) = &c.orcid {
                        o["orcid"] = json!(x);
                    }
                    if let Some(x) = &c.affiliation {
                        o["affiliation"] = json!(x);
                    }
                    o
                })
                .collect()
        };
        let related: Vec<Value> = self
            .sources
            .iter()
            .filter(|s| matches!(s.scheme.as_str(), "doi" | "arxiv"))
            .map(|s| {
                let id = if s.scheme == "arxiv" { format!("arXiv:{}", s.id) } else { s.id.clone() };
                json!({ "identifier": id, "relation": "cites" })
            })
            .collect();
        json!({
            "title": a.title,
            "upload_type": "publication",
            "publication_type": "preprint",
            "description": a.body,
            "creators": creators,
            "keywords": a.tags,
            "related_identifiers": related,
            "notes": format!("science-os unit {} version {} (BLAKE3 {})", a.id, a.version, a.content_hash),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measurements_read_like_a_paper() {
        let m = |value, uncertainty, systematic, unit: &str| Measurement {
            metric: "x".into(),
            value,
            uncertainty,
            systematic,
            unit: unit.into(),
            ..Default::default()
        };
        assert_eq!(format_measurement(&m(0.5921697998, Some(0.0011989), None, "1")), "x = 0.5922 ± 0.0012");
        assert_eq!(format_measurement(&m(67.3, Some(21.3), None, "km/s/Mpc")), "x = 67.3 ± 21.3 km/s/Mpc");
        assert_eq!(format_measurement(&m(67.0, Some(4.0), None, "km/s/Mpc")), "x = 67 ± 4 km/s/Mpc");
        assert_eq!(format_measurement(&m(1234.5, Some(200.0), Some(15.0), "K")), "x = 1234 ± 200 ± 15 (syst.) K");
        assert_eq!(format_measurement(&m(2.5, None, None, "K")), "x = 2.5 K");
        let limit = Measurement { bound: Bound::UpperLimit, confidence: Some(0.95), ..m(2.0, None, None, "K") };
        assert_eq!(format_measurement(&limit), "x < 2 K (95% CL)");
    }

    #[test]
    fn latex_input_cannot_run_commands() {
        assert_eq!(latex_escape("\\input{x} 5%"), "\\textbackslash{}input\\{x\\} 5\\%");
    }
}

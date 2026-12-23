use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::model::{
    Edge, EdgeKind, EvidenceLevel, ExplanatoryStats, GraphSnapshot, Measurement, ProblemKind,
    ProblemSeverity, ProblemSituation, Unit, UnitKind, UnitStatus,
};
use crate::quantity::{compare, normalize_name, Agreement, Comparison};

/// Two findings that report different values for the same thing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeasurementConflict {
    pub metric: String,
    pub subject: String,
    pub unit_ids: [String; 2],
    pub titles: [String; 2],
    pub measurements: [Measurement; 2],
    pub comparison: Comparison,
    /// Further disagreeing pairs for the same quantity that aren't listed.
    pub more: usize,
}

/// Pairs listed per quantity, and measurements compared per quantity. Well
/// studied quantities have thousands of values, and all pairs would be millions.
const PAIRS_LISTED: usize = 5;
const MEASUREMENTS_COMPARED: usize = 300;

/// Pairs of measurements of the same metric on the same subject that disagree,
/// or that differ without enough information to say. Strongest first. For a
/// quantity with more than 300 measurements, only the latest 300 are compared.
pub fn detect_conflicts(units: &[Unit]) -> Vec<MeasurementConflict> {
    let mut groups: BTreeMap<(String, String), Vec<(&Unit, &Measurement)>> = BTreeMap::new();
    for unit in units.iter().filter(|u| u.kind == UnitKind::Finding && u.status == UnitStatus::Active) {
        for m in &unit.measurements {
            if let Some(subject) = m.subject.as_deref().filter(|s| !s.trim().is_empty()) {
                groups
                    .entry((normalize_name(&m.metric), normalize_name(subject)))
                    .or_default()
                    .push((unit, m));
            }
        }
    }
    let rank = |c: &Comparison| match c.agreement {
        Agreement::Conflict => 0,
        Agreement::Undetermined => 1,
        _ => 2,
    };
    let stronger = |a: &Comparison, b: &Comparison| {
        rank(a).cmp(&rank(b)).then(b.sigma.unwrap_or(0.0).total_cmp(&a.sigma.unwrap_or(0.0)))
    };
    let mut out: Vec<MeasurementConflict> = Vec::new();
    for group in groups.values_mut() {
        group.sort_by(|(a, _), (b, _)| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
        group.truncate(MEASUREMENTS_COMPARED);
        let mut pairs = Vec::new();
        for (i, a) in group.iter().enumerate() {
            for b in &group[i + 1..] {
                if a.0.id != b.0.id {
                    if let Some(c) = compare(a.1, b.1).filter(|c| c.agreement != Agreement::Consistent) {
                        pairs.push((c, *a, *b));
                    }
                }
            }
        }
        pairs.sort_by(|a, b| stronger(&a.0, &b.0));
        let more = pairs.len().saturating_sub(PAIRS_LISTED);
        out.extend(pairs.into_iter().take(PAIRS_LISTED).map(|(comparison, (ua, ma), (ub, mb))| MeasurementConflict {
            metric: ma.metric.clone(),
            subject: ma.subject.clone().unwrap_or_default(),
            unit_ids: [ua.id.clone(), ub.id.clone()],
            titles: [ua.title.clone(), ub.title.clone()],
            measurements: [ma.clone(), mb.clone()],
            comparison,
            more,
        }));
    }
    out.sort_by(|a, b| stronger(&a.comparison, &b.comparison).then(a.unit_ids.cmp(&b.unit_ids)));
    out
}

pub fn detect_problem_situations(snapshot: &GraphSnapshot) -> Vec<ProblemSituation> {
    let unit_map: BTreeMap<&str, &Unit> = snapshot
        .units
        .iter()
        .map(|u| (u.id.as_str(), u))
        .collect();

    let mut incoming: BTreeMap<&str, Vec<&Edge>> = BTreeMap::new();
    let mut outgoing: BTreeMap<&str, Vec<&Edge>> = BTreeMap::new();
    let mut connected_pairs: BTreeSet<(&str, &str)> = BTreeSet::new();

    for edge in &snapshot.edges {
        incoming.entry(edge.target_id.as_str()).or_default().push(edge);
        outgoing.entry(edge.source_id.as_str()).or_default().push(edge);
        connected_pairs.insert((edge.source_id.as_str(), edge.target_id.as_str()));
        connected_pairs.insert((edge.target_id.as_str(), edge.source_id.as_str()));
    }

    let mut problems = Vec::new();

    for unit in &snapshot.units {
        let open = &unit.trust.open_challenges;
        if open.is_empty() || matches!(unit.status, UnitStatus::Superseded | UnitStatus::Refuted) {
            continue;
        }
        let mut ids = vec![unit.id.clone()];
        ids.extend(open.iter().cloned());
        problems.push(ProblemSituation {
            id: format!("ps_chal_{}", unit.id),
            kind: ProblemKind::UnresolvedChallenge,
            severity: ProblemSeverity::High,
            title: format!("Unresolved challenge against \"{}\"", unit.title),
            description: format!("{} open challenge(s) need an answer or a better explanation.", open.len()),
            unit_ids: ids,
        });
    }

    for c in detect_conflicts(&snapshot.units) {
        problems.push(ProblemSituation {
            id: format!("ps_conf_{}_{}_{}", c.unit_ids[0], c.unit_ids[1], normalize_name(&c.metric)),
            kind: ProblemKind::MeasurementConflict,
            severity: match c.comparison.agreement {
                Agreement::Conflict => ProblemSeverity::High,
                _ => ProblemSeverity::Medium,
            },
            title: format!("Two values for {} of {}", c.metric, c.subject),
            description: format!(
                "\"{}\" and \"{}\": {}.",
                c.titles[0], c.titles[1], c.comparison.detail
            ),
            unit_ids: c.unit_ids.to_vec(),
        });
    }

    for edge in &snapshot.edges {
        let (Some(source), Some(target)) =
            (unit_map.get(edge.source_id.as_str()), unit_map.get(edge.target_id.as_str()))
        else {
            continue;
        };
        if !source.is_live() {
            continue;
        }
        let weakened = matches!(target.status, UnitStatus::Refuted | UnitStatus::Retracted | UnitStatus::Superseded)
            || target.evidence == EvidenceLevel::Disputed;
        if edge.kind == EdgeKind::DependsOn && weakened {
            problems.push(ProblemSituation {
                id: format!("ps_dep_{}", edge.id),
                kind: ProblemKind::WeakenedDependency,
                severity: ProblemSeverity::High,
                title: format!("\"{}\" rests on something that weakened", source.title),
                description: format!(
                    "It depends on \"{}\", which is {} ({}).",
                    target.title,
                    target.status.as_str(),
                    target.evidence.as_str()
                ),
                unit_ids: vec![source.id.clone(), target.id.clone()],
            });
        }
        // Someone else's claim changed after this link was made.
        let relies = matches!(edge.kind, EdgeKind::DependsOn | EdgeKind::Supports | EdgeKind::Replicates | EdgeKind::Challenges);
        for (cited, pinned) in [(source, edge.source_version), (target, edge.target_version)] {
            if relies && cited.is_live() && cited.author_key != edge.author_key && cited.version > pinned {
                problems.push(ProblemSituation {
                    id: format!("ps_rev_{}_{}", edge.id, cited.id),
                    kind: ProblemKind::RevisedAfterCitation,
                    severity: ProblemSeverity::Medium,
                    title: format!("\"{}\" was edited after it was cited", cited.title),
                    description: format!(
                        "{} linked version {}, and it is now version {}. Check that the \"{}\" link still holds.",
                        edge.author, pinned, cited.version, edge.kind.as_str()
                    ),
                    unit_ids: vec![cited.id.clone(), edge.id.clone()],
                });
            }
        }
    }

    for unit in &snapshot.units {
        if unit.kind != UnitKind::Finding || !unit.is_live() {
            continue;
        }
        let out = outgoing.get(unit.id.as_str()).map(Vec::as_slice).unwrap_or(&[]);
        let linked = out.iter().any(|e| {
            e.kind == EdgeKind::Replicates
                || matches!(e.kind, EdgeKind::Supports | EdgeKind::Challenges)
                    && unit_map
                        .get(e.target_id.as_str())
                        .is_some_and(|t| t.kind == UnitKind::Explanation)
        });
        if !linked {
            problems.push(ProblemSituation {
                id: format!("ps_unexpl_{}", unit.id),
                kind: ProblemKind::UnexplainedFinding,
                severity: ProblemSeverity::Medium,
                title: format!("Unexplained finding: \"{}\"", unit.title),
                description: "Empirical observation has no explanation accounting for it yet."
                    .to_string(),
                unit_ids: vec![unit.id.clone()],
            });
        }
    }

    for unit in &snapshot.units {
        if unit.kind != UnitKind::Explanation
            || matches!(
                unit.status,
                UnitStatus::Superseded | UnitStatus::Refuted | UnitStatus::Retracted
            )
        {
            continue;
        }
        if unit.forbids.is_empty() || unit.assumptions.is_empty() {
            problems.push(ProblemSituation {
                id: format!("ps_vary_{}", unit.id),
                kind: ProblemKind::EasyToVaryExplanation,
                severity: ProblemSeverity::Medium,
                title: format!("Easy-to-vary explanation: \"{}\"", unit.title),
                description:
                    "Missing explicit falsifiers (forbids) or load-bearing assumptions.".to_string(),
                unit_ids: vec![unit.id.clone()],
            });
        }
    }

    let mut by_tag: BTreeMap<&str, Vec<&Unit>> = BTreeMap::new();
    for unit in &snapshot.units {
        for tag in &unit.tags {
            by_tag.entry(tag.as_str()).or_default().push(unit);
        }
    }
    let mut seen_bridges = BTreeSet::new();
    for exp in snapshot.units.iter().filter(|u| {
        u.kind == UnitKind::Explanation
            && matches!(u.status, UnitStatus::Surviving | UnitStatus::Conjecture)
    }) {
        for other in exp.tags.iter().filter_map(|t| by_tag.get(t.as_str())).flatten().copied() {
            if other.domain == exp.domain
                || !matches!(other.kind, UnitKind::Problem | UnitKind::Finding)
                || other.status == UnitStatus::Retracted
                || connected_pairs.contains(&(exp.id.as_str(), other.id.as_str()))
            {
                continue;
            }
            let shared: Vec<&str> = exp
                .tags
                .intersection(&other.tags)
                .map(String::as_str)
                .collect();
            // One shared tag is a coincidence; two are worth a look.
            if shared.len() >= 2 && seen_bridges.insert((exp.id.clone(), other.id.clone())) {
                problems.push(ProblemSituation {
                    id: format!("ps_bridge_{}_{}", exp.id, other.id),
                    kind: ProblemKind::UnexploredBridge,
                    severity: ProblemSeverity::Medium,
                    title: format!(
                        "Cross-domain bridge ({} -> {}): \"{}\"",
                        exp.domain, other.domain, exp.title
                    ),
                    description: format!(
                        "Shares tags [{}] with {} \"{}\" in {}.",
                        shared.join(", "),
                        other.kind.as_str(),
                        other.title,
                        other.domain
                    ),
                    unit_ids: vec![exp.id.clone(), other.id.clone()],
                });
            }
        }
    }

    for unit in &snapshot.units {
        if unit.kind != UnitKind::Problem || unit.status != UnitStatus::Active {
            continue;
        }
        let inc = incoming.get(unit.id.as_str()).map(Vec::as_slice).unwrap_or(&[]);
        let out = outgoing.get(unit.id.as_str()).map(Vec::as_slice).unwrap_or(&[]);
        let addressed = inc.iter().any(|e| e.kind == EdgeKind::Resolves)
            || out.iter().any(|e| {
                unit_map
                    .get(e.target_id.as_str())
                    .map(|u| u.kind == UnitKind::Explanation)
                    .unwrap_or(false)
            });
        if !addressed {
            problems.push(ProblemSituation {
                id: format!("ps_open_{}", unit.id),
                kind: ProblemKind::OpenProblem,
                severity: ProblemSeverity::Low,
                title: format!("Open problem: \"{}\"", unit.title),
                description: "No conjecture or resolution has been linked to this problem yet."
                    .to_string(),
                unit_ids: vec![unit.id.clone()],
            });
        }
    }

    problems.sort_by(|a, b| a.severity.cmp(&b.severity).then(a.id.cmp(&b.id)));
    problems
}

fn status_rank(status: UnitStatus) -> u8 {
    match status {
        UnitStatus::Surviving => 0,
        UnitStatus::Conjecture => 1,
        UnitStatus::Contested => 2,
        UnitStatus::Superseded => 3,
        UnitStatus::Refuted => 4,
        _ => 5,
    }
}

pub fn compute_explanatory_stats(snapshot: &GraphSnapshot) -> Vec<ExplanatoryStats> {
    let unit_map: BTreeMap<&str, &Unit> = snapshot
        .units
        .iter()
        .map(|u| (u.id.as_str(), u))
        .collect();

    let mut incoming: BTreeMap<&str, Vec<&Edge>> = BTreeMap::new();
    let mut outgoing: BTreeMap<&str, Vec<&Edge>> = BTreeMap::new();
    for edge in &snapshot.edges {
        incoming.entry(edge.target_id.as_str()).or_default().push(edge);
        outgoing.entry(edge.source_id.as_str()).or_default().push(edge);
    }

    let mut stats = Vec::new();
    for unit in snapshot
        .units
        .iter()
        .filter(|u| u.kind == UnitKind::Explanation)
    {
        let inc = incoming.get(unit.id.as_str()).map(Vec::as_slice).unwrap_or(&[]);
        let out = outgoing.get(unit.id.as_str()).map(Vec::as_slice).unwrap_or(&[]);

        let mut domains_connected = BTreeSet::new();
        domains_connected.insert(unit.domain.clone());

        let mut supporting_findings = 0usize;
        let unresolved_challenges = unit.trust.open_challenges.len();
        let mut criticisms_resolved = 0usize;

        for edge in inc {
            if let Some(src) = unit_map.get(edge.source_id.as_str()) {
                if edge.kind == EdgeKind::Supports && src.kind == UnitKind::Finding {
                    supporting_findings += 1;
                    domains_connected.insert(src.domain.clone());
                }
            }
        }

        for edge in out {
            if let Some(tgt) = unit_map.get(edge.target_id.as_str()) {
                if edge.kind == EdgeKind::Resolves && tgt.kind == UnitKind::Criticism {
                    criticisms_resolved += 1;
                }
                if matches!(edge.kind, EdgeKind::RelatesTo | EdgeKind::Supersedes) {
                    domains_connected.insert(tgt.domain.clone());
                }
            }
        }

        stats.push(ExplanatoryStats {
            explanation_id: unit.id.clone(),
            title: unit.title.clone(),
            status: unit.status,
            primary_domain: unit.domain.clone(),
            domains_connected,
            supporting_findings,
            unresolved_challenges,
            criticisms_resolved,
            has_falsifiers: !unit.forbids.is_empty(),
            has_assumptions: !unit.assumptions.is_empty(),
        });
    }

    stats.sort_by(|a, b| {
        status_rank(a.status)
            .cmp(&status_rank(b.status))
            .then(a.unresolved_challenges.cmp(&b.unresolved_challenges))
            .then((!a.has_falsifiers).cmp(&!b.has_falsifiers))
            .then(b.domains_connected.len().cmp(&a.domains_connected.len()))
            .then(b.supporting_findings.cmp(&a.supporting_findings))
            .then(a.explanation_id.cmp(&b.explanation_id))
    });
    stats
}

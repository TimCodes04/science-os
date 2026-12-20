use std::collections::{BTreeMap, BTreeSet};

use crate::model::{
    Edge, EdgeKind, ExplanatoryStats, GraphSnapshot, ProblemKind, ProblemSeverity,
    ProblemSituation, Unit, UnitKind, UnitStatus,
};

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
        if matches!(
            unit.status,
            UnitStatus::Superseded | UnitStatus::Refuted | UnitStatus::Archived | UnitStatus::Resolved
        ) {
            continue;
        }
        let inc = incoming.get(unit.id.as_str()).map(Vec::as_slice).unwrap_or(&[]);
        let mut active_challenges = Vec::new();
        for edge in inc.iter().filter(|e| e.kind == EdgeKind::Challenges) {
            if let Some(src) = unit_map.get(edge.source_id.as_str()) {
                let resolved_status =
                    matches!(src.status, UnitStatus::Resolved | UnitStatus::Archived);
                let has_resolves = incoming
                    .get(src.id.as_str())
                    .map(|es| es.iter().any(|e| e.kind == EdgeKind::Resolves))
                    .unwrap_or(false);
                if !resolved_status && !has_resolves {
                    active_challenges.push(src.id.clone());
                }
            }
        }
        if !active_challenges.is_empty() {
            let mut ids = vec![unit.id.clone()];
            ids.extend(active_challenges);
            problems.push(ProblemSituation {
                id: format!("ps_chal_{}", unit.id),
                kind: ProblemKind::UnresolvedChallenge,
                severity: ProblemSeverity::High,
                title: format!("Unresolved challenge against \"{}\"", unit.title),
                description: format!(
                    "{} active challenge(s) require resolution or a deeper explanation.",
                    ids.len() - 1
                ),
                unit_ids: ids,
            });
        }
    }

    for unit in &snapshot.units {
        if unit.kind != UnitKind::Finding || unit.status == UnitStatus::Archived {
            continue;
        }
        let out = outgoing.get(unit.id.as_str()).map(Vec::as_slice).unwrap_or(&[]);
        let linked = out.iter().any(|e| {
            matches!(e.kind, EdgeKind::Supports | EdgeKind::Challenges)
                && unit_map
                    .get(e.target_id.as_str())
                    .map(|t| t.kind == UnitKind::Explanation)
                    .unwrap_or(false)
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
                UnitStatus::Superseded | UnitStatus::Refuted | UnitStatus::Archived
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

    let mut seen_bridges = BTreeSet::new();
    for exp in snapshot.units.iter().filter(|u| {
        u.kind == UnitKind::Explanation
            && matches!(u.status, UnitStatus::Surviving | UnitStatus::Conjecture)
    }) {
        for other in &snapshot.units {
            if other.domain == exp.domain
                || !matches!(other.kind, UnitKind::Problem | UnitKind::Finding)
                || other.status == UnitStatus::Archived
                || connected_pairs.contains(&(exp.id.as_str(), other.id.as_str()))
            {
                continue;
            }
            let shared: Vec<&str> = exp
                .tags
                .intersection(&other.tags)
                .map(String::as_str)
                .collect();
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
        let mut unresolved_challenges = 0usize;
        let mut criticisms_resolved = 0usize;

        for edge in inc {
            if let Some(src) = unit_map.get(edge.source_id.as_str()) {
                if edge.kind == EdgeKind::Supports && src.kind == UnitKind::Finding {
                    supporting_findings += 1;
                    domains_connected.insert(src.domain.clone());
                } else if edge.kind == EdgeKind::Challenges {
                    let resolved = matches!(src.status, UnitStatus::Resolved | UnitStatus::Archived)
                        || incoming
                            .get(src.id.as_str())
                            .map(|es| es.iter().any(|e| e.kind == EdgeKind::Resolves))
                            .unwrap_or(false);
                    if !resolved {
                        unresolved_challenges += 1;
                    }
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

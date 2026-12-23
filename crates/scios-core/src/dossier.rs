use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::model::{
    ArtifactRef, CommitView, Edge, EdgeKind, EvidenceLevel, GraphSnapshot, Measurement, SourceRef,
    TrustSummary, Unit, UnitKind, UnitStatus,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DossierUnitRef {
    pub id: String,
    pub title: String,
    pub kind: UnitKind,
    pub status: UnitStatus,
    pub evidence: EvidenceLevel,
    pub author: String,
    pub domain: String,
    pub edge_kind: Option<EdgeKind>,
    pub rationale: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DossierExplanation {
    pub id: String,
    pub author: String,
    pub evidence: EvidenceLevel,
    pub trust: TrustSummary,
    pub title: String,
    pub body: String,
    pub status: UnitStatus,
    pub domain: String,
    pub scope: Option<String>,
    pub assumptions: Vec<String>,
    pub forbids: Vec<String>,
    pub has_falsifiers: bool,
    pub supporting_evidence: Vec<DossierUnitRef>,
    pub measurements: Vec<Measurement>,
    #[serde(default)]
    pub sources: Vec<SourceRef>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DossierFinding {
    pub id: String,
    pub author: String,
    pub evidence: EvidenceLevel,
    pub trust: TrustSummary,
    pub title: String,
    pub body: String,
    pub domain: String,
    pub measurements: Vec<Measurement>,
    pub artifacts: Vec<ArtifactRef>,
    #[serde(default)]
    pub sources: Vec<SourceRef>,
    pub produced_by: Vec<DossierUnitRef>,
    pub linked_explanations: Vec<DossierUnitRef>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DossierDebate {
    pub target_id: String,
    pub target_title: String,
    pub target_body: String,
    pub target_status: UnitStatus,
    pub target_domain: String,
    /// False once every objection has been settled.
    pub open: bool,
    pub challenges: Vec<DossierUnitRef>,
    pub resolutions: Vec<DossierUnitRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DossierCrossLink {
    pub unit_id: String,
    pub title: String,
    pub kind: UnitKind,
    pub target_domain: String,
    pub relation: String,
    pub shared_tags: Vec<String>,
}

/// Pure structural domain view with zero hardcoded template prose.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DomainDossier {
    pub domain: String,
    pub total_units: usize,
    /// Every explanation that hasn't been withdrawn, whatever its status:
    /// contested ones are what a reader most needs to see.
    pub explanations: Vec<DossierExplanation>,
    pub arguments: Vec<DossierUnitRef>,
    pub findings: Vec<DossierFinding>,
    pub debates: Vec<DossierDebate>,
    pub open_problems: Vec<DossierUnitRef>,
    pub cross_domain_links: Vec<DossierCrossLink>,
    pub related_domains: Vec<String>,
}

/// Category-free dynamic brief compiled from a query or focal unit's 1–2 hop subgraph.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TopicBrief {
    pub label: String,
    pub focus_unit: Option<DossierUnitRef>,
    pub seed_ids: Vec<String>,
    pub total_units: usize,
    pub tags: Vec<String>,
    /// Every explanation that hasn't been withdrawn, whatever its status:
    /// contested ones are what a reader most needs to see.
    pub explanations: Vec<DossierExplanation>,
    pub arguments: Vec<DossierUnitRef>,
    pub findings: Vec<DossierFinding>,
    pub debates: Vec<DossierDebate>,
    pub open_problems: Vec<DossierUnitRef>,
    pub adjacent_bridges: Vec<DossierCrossLink>,
    #[serde(default)]
    pub sources: Vec<SourceRef>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrontierProblem {
    pub id: String,
    pub title: String,
    pub body: String,
    pub kind: UnitKind,
    pub status: UnitStatus,
    pub reason: String,
    pub tags: Vec<String>,
    pub measurements: Vec<Measurement>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagCount {
    pub tag: String,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrontierCounts {
    pub total_units: usize,
    pub total_edges: usize,
    pub total_commits: usize,
    pub active_debates: usize,
    pub open_problems: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrontierSnapshot {
    pub counts: FrontierCounts,
    pub debates: Vec<DossierDebate>,
    pub open_problems: Vec<FrontierProblem>,
    pub recent_commits: Vec<CommitView>,
    pub emergent_tags: Vec<TagCount>,
}

struct SubgraphSections {
    explanations: Vec<DossierExplanation>,
    arguments: Vec<DossierUnitRef>,
    findings: Vec<DossierFinding>,
    debates: Vec<DossierDebate>,
    open_problems: Vec<DossierUnitRef>,
}

fn make_unit_ref(u: &Unit, edge_kind: Option<EdgeKind>, rationale: Option<String>) -> DossierUnitRef {
    DossierUnitRef {
        id: u.id.clone(),
        title: u.title.clone(),
        kind: u.kind,
        status: u.status,
        evidence: u.evidence,
        author: u.author.clone(),
        domain: u.domain.clone(),
        edge_kind,
        rationale,
    }
}

/// Order for listing rival answers: how they have fared, never how popular.
pub(crate) fn standing(status: UnitStatus) -> u8 {
    match status {
        UnitStatus::Surviving => 0,
        UnitStatus::Contested => 1,
        UnitStatus::Active | UnitStatus::Resolved | UnitStatus::Conjecture => 2,
        UnitStatus::Superseded => 3,
        UnitStatus::Refuted => 4,
        UnitStatus::Retracted => 5,
    }
}

type UnitIndex<'a> = BTreeMap<&'a str, &'a Unit>;
type EdgeIndex<'a> = BTreeMap<&'a str, Vec<&'a Edge>>;

/// Units by ID, and links by their target and by their source.
fn build_indexes(snapshot: &GraphSnapshot) -> (UnitIndex<'_>, EdgeIndex<'_>, EdgeIndex<'_>) {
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
    (unit_map, incoming, outgoing)
}

fn collect_debate(
    u: &Unit,
    unit_map: &BTreeMap<&str, &Unit>,
    incoming: &BTreeMap<&str, Vec<&Edge>>,
    allow_non_explanation: bool,
) -> Option<DossierDebate> {
    if !allow_non_explanation && u.kind != UnitKind::Explanation {
        return None;
    }

    let inc = incoming.get(u.id.as_str()).map(Vec::as_slice).unwrap_or(&[]);
    let mut challenges = Vec::new();
    let mut resolutions = Vec::new();
    let mut seen_challenges = BTreeSet::new();
    let mut seen_resolutions = BTreeSet::new();

    for edge in inc {
        if edge.kind == EdgeKind::Challenges {
            if let Some(src) = unit_map.get(edge.source_id.as_str()) {
                if seen_challenges.insert(src.id.clone()) {
                    challenges.push(make_unit_ref(
                        src,
                        Some(edge.kind),
                        Some(edge.rationale.clone()),
                    ));
                }
                for c_in in incoming.get(src.id.as_str()).map(Vec::as_slice).unwrap_or(&[]) {
                    if c_in.kind == EdgeKind::Resolves {
                        if let Some(ru) = unit_map.get(c_in.source_id.as_str()) {
                            if seen_resolutions.insert(ru.id.clone()) {
                                resolutions.push(make_unit_ref(
                                    ru,
                                    Some(c_in.kind),
                                    Some(c_in.rationale.clone()),
                                ));
                            }
                        }
                    }
                }
            }
        } else if edge.kind == EdgeKind::Supersedes || edge.kind == EdgeKind::Resolves {
            if let Some(src) = unit_map.get(edge.source_id.as_str()) {
                if seen_resolutions.insert(src.id.clone()) {
                    resolutions.push(make_unit_ref(
                        src,
                        Some(edge.kind),
                        Some(edge.rationale.clone()),
                    ));
                }
            }
        }
    }

    if matches!(u.status, UnitStatus::Contested | UnitStatus::Refuted) || !challenges.is_empty() {
        Some(DossierDebate {
            target_id: u.id.clone(),
            target_title: u.title.clone(),
            target_body: u.body.clone(),
            target_status: u.status,
            target_domain: u.domain.clone(),
            open: u.evidence == EvidenceLevel::Disputed,
            challenges,
            resolutions,
        })
    } else {
        None
    }
}

fn extract_sections(
    units: &[&Unit],
    unit_map: &BTreeMap<&str, &Unit>,
    incoming: &BTreeMap<&str, Vec<&Edge>>,
    outgoing: &BTreeMap<&str, Vec<&Edge>>,
    allow_non_explanation_debates: bool,
) -> SubgraphSections {
    let mut explanations = Vec::new();
    let mut arguments = Vec::new();
    let mut findings = Vec::new();
    let mut debates = Vec::new();
    let mut open_problems = Vec::new();

    for &u in units {
        let inc = incoming.get(u.id.as_str()).map(Vec::as_slice).unwrap_or(&[]);
        let out = outgoing.get(u.id.as_str()).map(Vec::as_slice).unwrap_or(&[]);

        if u.kind == UnitKind::Explanation {
            let mut supporting_evidence = Vec::new();
            let mut gathered_measurements = u.measurements.clone();
            for edge in inc {
                if edge.kind == EdgeKind::Supports {
                    if let Some(src) = unit_map.get(edge.source_id.as_str()) {
                        supporting_evidence.push(make_unit_ref(
                            src,
                            Some(edge.kind),
                            Some(edge.rationale.clone()),
                        ));
                        gathered_measurements.extend(src.measurements.clone());
                    }
                }
            }

            let exp = DossierExplanation {
                id: u.id.clone(),
                author: u.author.clone(),
                evidence: u.evidence,
                trust: u.trust.clone(),
                title: u.title.clone(),
                body: u.body.clone(),
                status: u.status,
                domain: u.domain.clone(),
                scope: u.scope.clone(),
                assumptions: u.assumptions.clone(),
                forbids: u.forbids.clone(),
                has_falsifiers: !u.forbids.is_empty(),
                supporting_evidence,
                measurements: gathered_measurements,
                sources: u.sources.clone(),
            };

            if u.is_live() {
                explanations.push(exp);
            }

            if let Some(debate) = collect_debate(u, unit_map, incoming, true) {
                debates.push(debate);
            }
        } else if u.kind == UnitKind::Finding {
            let mut produced_by = Vec::new();
            let mut artifacts = u.artifacts.clone();
            let mut linked_explanations = Vec::new();

            for edge in inc {
                if edge.kind == EdgeKind::Produced {
                    if let Some(src) = unit_map.get(edge.source_id.as_str()) {
                        produced_by.push(make_unit_ref(
                            src,
                            Some(edge.kind),
                            Some(edge.rationale.clone()),
                        ));
                        for p_out in outgoing.get(src.id.as_str()).map(Vec::as_slice).unwrap_or(&[])
                        {
                            if matches!(p_out.kind, EdgeKind::Produced | EdgeKind::DependsOn) {
                                if let Some(art) = unit_map.get(p_out.target_id.as_str()) {
                                    artifacts.extend(art.artifacts.clone());
                                }
                            }
                        }
                    }
                }
            }

            for edge in out {
                if matches!(edge.kind, EdgeKind::Supports | EdgeKind::Challenges) {
                    if let Some(tgt) = unit_map.get(edge.target_id.as_str()) {
                        if tgt.kind == UnitKind::Explanation {
                            linked_explanations.push(make_unit_ref(
                                tgt,
                                Some(edge.kind),
                                Some(edge.rationale.clone()),
                            ));
                        }
                    }
                }
            }

            findings.push(DossierFinding {
                id: u.id.clone(),
                author: u.author.clone(),
                evidence: u.evidence,
                trust: u.trust.clone(),
                title: u.title.clone(),
                body: u.body.clone(),
                domain: u.domain.clone(),
                measurements: u.measurements.clone(),
                artifacts,
                sources: u.sources.clone(),
                produced_by,
                linked_explanations,
            });

            if allow_non_explanation_debates {
                if let Some(debate) = collect_debate(u, unit_map, incoming, true) {
                    debates.push(debate);
                }
            }
        } else if u.kind == UnitKind::Argument && u.is_live() {
            arguments.push(make_unit_ref(u, None, None));
        } else if u.kind == UnitKind::Problem && u.status == UnitStatus::Active {
            open_problems.push(make_unit_ref(u, None, Some(u.body.clone())));
            if allow_non_explanation_debates {
                if let Some(debate) = collect_debate(u, unit_map, incoming, true) {
                    debates.push(debate);
                }
            }
        } else if allow_non_explanation_debates {
            if let Some(debate) = collect_debate(u, unit_map, incoming, true) {
                debates.push(debate);
            }
        }
    }

    explanations.sort_by_key(|e| standing(e.status));
    SubgraphSections {
        explanations,
        arguments,
        findings,
        debates,
        open_problems,
    }
}

fn ranked_tags(units: &[Unit], limit: usize) -> Vec<TagCount> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for u in units {
        for t in &u.tags {
            let trimmed = t.trim();
            if !trimmed.is_empty() {
                *counts.entry(trimmed.to_string()).or_default() += 1;
            }
        }
    }
    let mut list: Vec<TagCount> = counts
        .into_iter()
        .map(|(tag, count)| TagCount { tag, count })
        .collect();
    list.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.tag.cmp(&b.tag)));
    list.truncate(limit);
    list
}

pub fn build_domain_dossier(snapshot: &GraphSnapshot, domain: &str) -> DomainDossier {
    let target_domain = if domain.trim().is_empty() {
        "all"
    } else {
        domain.trim()
    };
    let is_all = target_domain.eq_ignore_ascii_case("all");

    let (unit_map, incoming, outgoing) = build_indexes(snapshot);

    let domain_units: Vec<&Unit> = snapshot
        .units
        .iter()
        .filter(|u| is_all || u.domain.eq_ignore_ascii_case(target_domain))
        .collect();

    let sections = extract_sections(&domain_units, &unit_map, &incoming, &outgoing, false);

    let mut cross_domain_links = Vec::new();
    let mut seen_cross = BTreeSet::new();
    let mut related_domains_set = BTreeSet::new();

    for &u in &domain_units {
        for edge in outgoing.get(u.id.as_str()).map(Vec::as_slice).unwrap_or(&[]) {
            if let Some(tgt) = unit_map.get(edge.target_id.as_str()) {
                if tgt.domain != u.domain && seen_cross.insert(tgt.id.clone()) {
                    related_domains_set.insert(tgt.domain.clone());
                    cross_domain_links.push(DossierCrossLink {
                        unit_id: tgt.id.clone(),
                        title: tgt.title.clone(),
                        kind: tgt.kind,
                        target_domain: tgt.domain.clone(),
                        relation: edge.kind.as_str().to_string(),
                        shared_tags: u.tags.intersection(&tgt.tags).cloned().collect(),
                    });
                }
            }
        }
        for edge in incoming.get(u.id.as_str()).map(Vec::as_slice).unwrap_or(&[]) {
            if let Some(src) = unit_map.get(edge.source_id.as_str()) {
                if src.domain != u.domain && seen_cross.insert(src.id.clone()) {
                    related_domains_set.insert(src.domain.clone());
                    cross_domain_links.push(DossierCrossLink {
                        unit_id: src.id.clone(),
                        title: src.title.clone(),
                        kind: src.kind,
                        target_domain: src.domain.clone(),
                        relation: edge.kind.as_str().to_string(),
                        shared_tags: u.tags.intersection(&src.tags).cloned().collect(),
                    });
                }
            }
        }
        for other in &snapshot.units {
            if other.domain == u.domain || seen_cross.contains(&other.id) {
                continue;
            }
            let shared: Vec<String> = u.tags.intersection(&other.tags).cloned().collect();
            if shared.len() >= 2 && seen_cross.insert(other.id.clone()) {
                related_domains_set.insert(other.domain.clone());
                cross_domain_links.push(DossierCrossLink {
                    unit_id: other.id.clone(),
                    title: other.title.clone(),
                    kind: other.kind,
                    target_domain: other.domain.clone(),
                    relation: "shared_concepts".to_string(),
                    shared_tags: shared,
                });
            }
        }
    }

    cross_domain_links.truncate(8);

    DomainDossier {
        domain: target_domain.to_string(),
        total_units: domain_units.len(),
        explanations: sections.explanations,
        arguments: sections.arguments,
        findings: sections.findings,
        debates: sections.debates,
        open_problems: sections.open_problems,
        cross_domain_links,
        related_domains: related_domains_set.into_iter().collect(),
    }
}

pub fn build_topic_brief(
    subgraph: &GraphSnapshot,
    seed_ids: &[String],
    label: &str,
    focus_unit_id: Option<&str>,
) -> TopicBrief {
    let (unit_map, incoming, outgoing) = build_indexes(subgraph);
    let all_units: Vec<&Unit> = subgraph.units.iter().collect();
    let sections = extract_sections(&all_units, &unit_map, &incoming, &outgoing, true);

    let focus_unit = focus_unit_id
        .and_then(|id| unit_map.get(id).copied())
        .map(|u| make_unit_ref(u, None, None));

    let seed_set: BTreeSet<&str> = seed_ids.iter().map(String::as_str).collect();
    let mut adjacent_bridges = Vec::new();
    let mut seen_bridge: BTreeSet<String> = BTreeSet::new();
    if let Some(fid) = focus_unit_id {
        seen_bridge.insert(fid.to_string());
    }

    let anchor_ids: Vec<&str> = if let Some(fid) = focus_unit_id {
        vec![fid]
    } else {
        seed_ids.iter().map(String::as_str).collect()
    };

    // Pass 1: units connected across non-seed boundaries or via lateral relations
    for anchor_id in &anchor_ids {
        let Some(&anchor) = unit_map.get(anchor_id) else {
            continue;
        };
        for edge in outgoing.get(anchor_id).map(Vec::as_slice).unwrap_or(&[]) {
            if let Some(&tgt) = unit_map.get(edge.target_id.as_str()) {
                if (!seed_set.contains(tgt.id.as_str())
                    || matches!(
                        edge.kind,
                        EdgeKind::RelatesTo | EdgeKind::Supersedes | EdgeKind::DependsOn
                    ))
                    && seen_bridge.insert(tgt.id.clone())
                {
                    adjacent_bridges.push(DossierCrossLink {
                        unit_id: tgt.id.clone(),
                        title: tgt.title.clone(),
                        kind: tgt.kind,
                        target_domain: tgt.domain.clone(),
                        relation: edge.kind.as_str().to_string(),
                        shared_tags: anchor.tags.intersection(&tgt.tags).cloned().collect(),
                    });
                }
            }
        }
        for edge in incoming.get(anchor_id).map(Vec::as_slice).unwrap_or(&[]) {
            if let Some(&src) = unit_map.get(edge.source_id.as_str()) {
                if (!seed_set.contains(src.id.as_str())
                    || matches!(
                        edge.kind,
                        EdgeKind::RelatesTo | EdgeKind::Supersedes | EdgeKind::DependsOn
                    ))
                    && seen_bridge.insert(src.id.clone())
                {
                    adjacent_bridges.push(DossierCrossLink {
                        unit_id: src.id.clone(),
                        title: src.title.clone(),
                        kind: src.kind,
                        target_domain: src.domain.clone(),
                        relation: edge.kind.as_str().to_string(),
                        shared_tags: anchor.tags.intersection(&src.tags).cloned().collect(),
                    });
                }
            }
        }
    }

    // Pass 2: fill any remaining slots with direct neighbors of anchors in subgraph
    if adjacent_bridges.len() < 8 {
        for anchor_id in &anchor_ids {
            let Some(&anchor) = unit_map.get(anchor_id) else {
                continue;
            };
            for edge in outgoing.get(anchor_id).map(Vec::as_slice).unwrap_or(&[]) {
                if adjacent_bridges.len() >= 8 {
                    break;
                }
                if let Some(&tgt) = unit_map.get(edge.target_id.as_str()) {
                    if seen_bridge.insert(tgt.id.clone()) {
                        adjacent_bridges.push(DossierCrossLink {
                            unit_id: tgt.id.clone(),
                            title: tgt.title.clone(),
                            kind: tgt.kind,
                            target_domain: tgt.domain.clone(),
                            relation: edge.kind.as_str().to_string(),
                            shared_tags: anchor.tags.intersection(&tgt.tags).cloned().collect(),
                        });
                    }
                }
            }
            for edge in incoming.get(anchor_id).map(Vec::as_slice).unwrap_or(&[]) {
                if adjacent_bridges.len() >= 8 {
                    break;
                }
                if let Some(&src) = unit_map.get(edge.source_id.as_str()) {
                    if seen_bridge.insert(src.id.clone()) {
                        adjacent_bridges.push(DossierCrossLink {
                            unit_id: src.id.clone(),
                            title: src.title.clone(),
                            kind: src.kind,
                            target_domain: src.domain.clone(),
                            relation: edge.kind.as_str().to_string(),
                            shared_tags: anchor.tags.intersection(&src.tags).cloned().collect(),
                        });
                    }
                }
            }
        }
    }

    adjacent_bridges.truncate(8);

    let tags = ranked_tags(&subgraph.units, 8)
        .into_iter()
        .map(|tc| tc.tag)
        .collect();

    let mut source_set: BTreeSet<SourceRef> = BTreeSet::new();
    for u in &subgraph.units {
        for s in &u.sources {
            source_set.insert(s.clone());
        }
    }
    let sources: Vec<SourceRef> = source_set.into_iter().collect();

    TopicBrief {
        label: if label.trim().is_empty() {
            "Knowledge Frontier".to_string()
        } else {
            label.trim().to_string()
        },
        focus_unit,
        seed_ids: seed_ids.to_vec(),
        total_units: subgraph.units.len(),
        tags,
        explanations: sections.explanations,
        arguments: sections.arguments,
        findings: sections.findings,
        debates: sections.debates,
        open_problems: sections.open_problems,
        adjacent_bridges,
        sources,
    }
}

/// `snapshot` only has to hold the units that could be on the frontier; `totals`
/// (units, links, commits) and tags describe the whole repository.
pub fn build_frontier(
    snapshot: &GraphSnapshot,
    recent_commits: Vec<CommitView>,
    totals: (usize, usize, usize),
    emergent_tags: Vec<TagCount>,
    limit: usize,
) -> FrontierSnapshot {
    let (unit_map, incoming, outgoing) = build_indexes(snapshot);
    let cap = limit.max(1);

    let mut debates = Vec::new();
    let mut open_problems = Vec::new();

    for u in &snapshot.units {
        if let Some(debate) = collect_debate(u, &unit_map, &incoming, true).filter(|d| d.open) {
            debates.push(debate);
        }

        if u.kind == UnitKind::Problem && u.status == UnitStatus::Active {
            open_problems.push(FrontierProblem {
                id: u.id.clone(),
                title: u.title.clone(),
                body: u.body.clone(),
                kind: u.kind,
                status: u.status,
                reason: "open_problem".to_string(),
                tags: u.tags.iter().cloned().collect(),
                measurements: u.measurements.clone(),
            });
        } else if u.kind == UnitKind::Finding && u.is_live() {
            let has_explanation_link = outgoing
                .get(u.id.as_str())
                .map(|edges| {
                    edges.iter().any(|e| {
                        // A replication is explained by whatever explains the original.
                        e.kind == EdgeKind::Replicates
                            || matches!(e.kind, EdgeKind::Supports | EdgeKind::Challenges)
                                && unit_map
                                    .get(e.target_id.as_str())
                                    .is_some_and(|tgt| tgt.kind == UnitKind::Explanation)
                    })
                })
                .unwrap_or(false);
            if !has_explanation_link {
                open_problems.push(FrontierProblem {
                    id: u.id.clone(),
                    title: u.title.clone(),
                    body: u.body.clone(),
                    kind: u.kind,
                    status: u.status,
                    reason: "unexplained_finding".to_string(),
                    tags: u.tags.iter().cloned().collect(),
                    measurements: u.measurements.clone(),
                });
            }
        }
    }

    debates.sort_by(|a, b| {
        b.challenges
            .len()
            .cmp(&a.challenges.len())
            .then_with(|| a.target_id.cmp(&b.target_id))
    });
    let total_active_debates = debates.len();
    debates.truncate(cap);

    open_problems.sort_by(|a, b| a.reason.cmp(&b.reason).then_with(|| a.id.cmp(&b.id)));
    let total_open_problems = open_problems.len();
    open_problems.truncate(cap);

    FrontierSnapshot {
        counts: FrontierCounts {
            total_units: totals.0,
            total_edges: totals.1,
            total_commits: totals.2,
            active_debates: total_active_debates,
            open_problems: total_open_problems,
        },
        debates,
        open_problems,
        recent_commits,
        emergent_tags,
    }
}

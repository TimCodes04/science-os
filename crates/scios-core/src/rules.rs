use std::collections::{BTreeMap, BTreeSet};

use chrono::Utc;

use crate::model::{
    hash_edge_payload, hash_unit_payload, CriticismSeverity, DiffOp, DiffProposal, DomainPolicy,
    Edge, EdgeKind, GraphSnapshot, RuleDefinition, RuleSeverity, RuleViolation, Unit, UnitKind,
    UnitStatus, ValidationResult,
};

pub fn epistemic_rules() -> Vec<RuleDefinition> {
    vec![
        RuleDefinition {
            id: "R1_VALID_TOPOLOGY".to_string(),
            name: "Valid Graph Topology & Fallibilist Status".to_string(),
            description: "Disallows duplicate IDs, dangling edge endpoints, self-loops, and invalid status-for-kind states.".to_string(),
            severity: RuleSeverity::Error,
        },
        RuleDefinition {
            id: "R2_SURVIVING_NO_UNRESOLVED_CHALLENGE".to_string(),
            name: "Surviving Explanations Cannot Ignore Unresolved Challenges".to_string(),
            description: "An explanation cannot hold status \"surviving\" while an unresolved \"challenges\" edge from a finding or fatal criticism targets it.".to_string(),
            severity: RuleSeverity::Error,
        },
        RuleDefinition {
            id: "R3_SURVIVING_REQUIRES_TEST".to_string(),
            name: "Surviving Explanations Require Empirical/Procedural Risk".to_string(),
            description: "An explanation cannot claim \"surviving\" without at least one incoming \"supports\" edge from a finding or procedure; untested ideas stay \"conjecture\".".to_string(),
            severity: RuleSeverity::Error,
        },
        RuleDefinition {
            id: "R4_HARD_TO_VARY_LINT".to_string(),
            name: "Hard-to-Vary Explanation Lint".to_string(),
            description: "Warns (or blocks under strict domain policy) when an explanation lacks explicit \"forbids\" falsifiers or \"scope\".".to_string(),
            severity: RuleSeverity::Warning,
        },
        RuleDefinition {
            id: "R5_PROVENANCE_LINT".to_string(),
            name: "Grounded Provenance & Domain Policy Check".to_string(),
            description: "Findings commit freely with a provenance lint if unlinked from a procedure/artifact; optional domain policies can require measurements or artifacts.".to_string(),
            severity: RuleSeverity::Warning,
        },
        RuleDefinition {
            id: "R6_IMPACT_PROPAGATION".to_string(),
            name: "Downstream Dependency Impact Propagation".to_string(),
            description: "Warns about downstream units linked via \"depends_on\" when an upstream unit transitions to \"contested\", \"refuted\", or \"superseded\".".to_string(),
            severity: RuleSeverity::Warning,
        },
    ]
}

fn default_status_for(kind: UnitKind) -> UnitStatus {
    match kind {
        UnitKind::Explanation => UnitStatus::Conjecture,
        _ => UnitStatus::Active,
    }
}

fn short_id(prefix: &str, seed_bytes: &[u8]) -> String {
    let hex = blake3::hash(seed_bytes).to_hex();
    format!("{prefix}_{}", &hex[..10])
}

pub fn validate_proposal(snapshot: &GraphSnapshot, proposal: &DiffProposal) -> ValidationResult {
    validate_proposal_with_policies(snapshot, proposal, &[])
}

pub fn validate_proposal_with_policies(
    snapshot: &GraphSnapshot,
    proposal: &DiffProposal,
    policies: &[DomainPolicy],
) -> ValidationResult {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    if proposal.operations.is_empty() {
        errors.push(RuleViolation {
            rule_id: "R1_VALID_TOPOLOGY".to_string(),
            severity: RuleSeverity::Error,
            message: "Diff proposal must contain at least one operation.".to_string(),
            target_id: None,
        });
    }

    let policy_map: BTreeMap<String, &DomainPolicy> = policies
        .iter()
        .map(|p| (p.domain.to_lowercase(), p))
        .collect();

    let mut unit_map: BTreeMap<String, Unit> = snapshot
        .units
        .iter()
        .cloned()
        .map(|u| (u.id.clone(), u))
        .collect();
    let mut edge_map: BTreeMap<String, Edge> = snapshot
        .edges
        .iter()
        .cloned()
        .map(|e| (e.id.clone(), e))
        .collect();

    let now = Utc::now().to_rfc3339();
    let mut touched_units = BTreeSet::new();
    let mut degraded_units = BTreeSet::new();
    let mut resolved_operations = Vec::with_capacity(proposal.operations.len());

    // Phase 1: Simulate operations & R1 topology/status validation
    for (idx, op) in proposal.operations.iter().enumerate() {
        match op {
            DiffOp::AddUnit {
                id,
                kind,
                title,
                body,
                status,
                domain,
                tags,
                scope,
                assumptions,
                forbids,
                criticism_severity,
                measurements,
                artifacts,
                sources,
                metadata,
            } => {
                let assigned_id = match id {
                    Some(explicit) => explicit.clone(),
                    None => {
                        let seed = format!(
                            "{}:{}:{}:{}:{}",
                            proposal.author, proposal.message, now, idx, title
                        );
                        short_id(&kind.as_str()[..3], seed.as_bytes())
                    }
                };

                if unit_map.contains_key(&assigned_id) {
                    errors.push(RuleViolation {
                        rule_id: "R1_VALID_TOPOLOGY".to_string(),
                        severity: RuleSeverity::Error,
                        message: format!(
                            "Unit \"{assigned_id}\" already exists. Use update_unit to modify it."
                        ),
                        target_id: Some(assigned_id),
                    });
                    continue;
                }

                let resolved_status = status.unwrap_or_else(|| default_status_for(*kind));
                if !resolved_status.is_valid_for(*kind) {
                    errors.push(RuleViolation {
                        rule_id: "R1_VALID_TOPOLOGY".to_string(),
                        severity: RuleSeverity::Error,
                        message: format!(
                            "Status \"{}\" is invalid for unit kind \"{}\".",
                            resolved_status.as_str(),
                            kind.as_str()
                        ),
                        target_id: Some(assigned_id),
                    });
                    continue;
                }

                let mut unit = Unit {
                    id: assigned_id.clone(),
                    content_hash: String::new(),
                    kind: *kind,
                    title: title.clone(),
                    body: body.clone(),
                    status: resolved_status,
                    domain: domain.clone(),
                    tags: tags.clone(),
                    scope: scope.clone(),
                    assumptions: assumptions.clone(),
                    forbids: forbids.clone(),
                    criticism_severity: *criticism_severity,
                    measurements: measurements.clone(),
                    artifacts: artifacts.clone(),
                    sources: sources.clone(),
                    metadata: metadata.clone(),
                    author: proposal.author.clone(),
                    author_kind: proposal.author_kind,
                    version: 1,
                    created_at: now.clone(),
                    updated_at: now.clone(),
                };
                unit.content_hash = hash_unit_payload(&unit);

                resolved_operations.push(DiffOp::AddUnit {
                    id: Some(assigned_id.clone()),
                    kind: *kind,
                    title: title.clone(),
                    body: body.clone(),
                    status: Some(resolved_status),
                    domain: domain.clone(),
                    tags: tags.clone(),
                    scope: scope.clone(),
                    assumptions: assumptions.clone(),
                    forbids: forbids.clone(),
                    criticism_severity: *criticism_severity,
                    measurements: measurements.clone(),
                    artifacts: artifacts.clone(),
                    sources: sources.clone(),
                    metadata: metadata.clone(),
                });

                unit_map.insert(assigned_id.clone(), unit);
                touched_units.insert(assigned_id);
            }
            DiffOp::UpdateUnit {
                id,
                title,
                body,
                status,
                domain,
                tags,
                scope,
                assumptions,
                forbids,
                criticism_severity,
                measurements,
                artifacts,
                sources,
                metadata,
            } => {
                let Some(existing) = unit_map.get(id).cloned() else {
                    errors.push(RuleViolation {
                        rule_id: "R1_VALID_TOPOLOGY".to_string(),
                        severity: RuleSeverity::Error,
                        message: format!("Cannot update missing unit \"{id}\"."),
                        target_id: Some(id.clone()),
                    });
                    continue;
                };

                let next_status = status.unwrap_or(existing.status);
                if !next_status.is_valid_for(existing.kind) {
                    errors.push(RuleViolation {
                        rule_id: "R1_VALID_TOPOLOGY".to_string(),
                        severity: RuleSeverity::Error,
                        message: format!(
                            "Status \"{}\" is invalid for unit kind \"{}\".",
                            next_status.as_str(),
                            existing.kind.as_str()
                        ),
                        target_id: Some(id.clone()),
                    });
                    continue;
                }

                if next_status != existing.status
                    && matches!(
                        next_status,
                        UnitStatus::Contested | UnitStatus::Refuted | UnitStatus::Superseded
                    )
                {
                    degraded_units.insert(existing.id.clone());
                }

                let mut updated = existing;
                if let Some(t) = title {
                    updated.title = t.clone();
                }
                if let Some(b) = body {
                    updated.body = b.clone();
                }
                updated.status = next_status;
                if let Some(d) = domain {
                    updated.domain = d.clone();
                }
                if let Some(tg) = tags {
                    updated.tags = tg.clone();
                }
                if let Some(sc) = scope {
                    updated.scope = Some(sc.clone());
                }
                if let Some(a) = assumptions {
                    updated.assumptions = a.clone();
                }
                if let Some(f) = forbids {
                    updated.forbids = f.clone();
                }
                if let Some(cs) = criticism_severity {
                    updated.criticism_severity = Some(*cs);
                }
                if let Some(m) = measurements {
                    updated.measurements = m.clone();
                }
                if let Some(art) = artifacts {
                    updated.artifacts = art.clone();
                }
                if let Some(src) = sources {
                    updated.sources = src.clone();
                }
                if let Some(meta) = metadata {
                    updated.metadata = meta.clone();
                }
                updated.version += 1;
                updated.updated_at = now.clone();
                updated.content_hash = hash_unit_payload(&updated);

                unit_map.insert(id.clone(), updated);
                touched_units.insert(id.clone());
                resolved_operations.push(op.clone());
            }
            DiffOp::AddEdge {
                id,
                source_id,
                target_id,
                kind,
                rationale,
                weight,
            } => {
                if source_id == target_id {
                    errors.push(RuleViolation {
                        rule_id: "R1_VALID_TOPOLOGY".to_string(),
                        severity: RuleSeverity::Error,
                        message: format!("Self-loop disallowed on unit \"{source_id}\"."),
                        target_id: Some(source_id.clone()),
                    });
                    continue;
                }
                if !unit_map.contains_key(source_id) {
                    errors.push(RuleViolation {
                        rule_id: "R1_VALID_TOPOLOGY".to_string(),
                        severity: RuleSeverity::Error,
                        message: format!("Edge source unit \"{source_id}\" does not exist."),
                        target_id: Some(source_id.clone()),
                    });
                    continue;
                }
                if !unit_map.contains_key(target_id) {
                    errors.push(RuleViolation {
                        rule_id: "R1_VALID_TOPOLOGY".to_string(),
                        severity: RuleSeverity::Error,
                        message: format!("Edge target unit \"{target_id}\" does not exist."),
                        target_id: Some(target_id.clone()),
                    });
                    continue;
                }

                let assigned_id = match id {
                    Some(explicit) => explicit.clone(),
                    None => {
                        let seed = format!(
                            "{}:{}:{}:{}:{}",
                            source_id,
                            target_id,
                            kind.as_str(),
                            now,
                            idx
                        );
                        short_id("edg", seed.as_bytes())
                    }
                };

                if edge_map.contains_key(&assigned_id) {
                    errors.push(RuleViolation {
                        rule_id: "R1_VALID_TOPOLOGY".to_string(),
                        severity: RuleSeverity::Error,
                        message: format!("Edge \"{assigned_id}\" already exists."),
                        target_id: Some(assigned_id),
                    });
                    continue;
                }

                let mut edge = Edge {
                    id: assigned_id.clone(),
                    content_hash: String::new(),
                    source_id: source_id.clone(),
                    target_id: target_id.clone(),
                    kind: *kind,
                    rationale: rationale.clone(),
                    weight: *weight,
                    author: proposal.author.clone(),
                    author_kind: proposal.author_kind,
                    created_at: now.clone(),
                };
                edge.content_hash = hash_edge_payload(&edge);

                resolved_operations.push(DiffOp::AddEdge {
                    id: Some(assigned_id.clone()),
                    source_id: source_id.clone(),
                    target_id: target_id.clone(),
                    kind: *kind,
                    rationale: rationale.clone(),
                    weight: *weight,
                });

                edge_map.insert(assigned_id, edge);
                touched_units.insert(source_id.clone());
                touched_units.insert(target_id.clone());
            }
            DiffOp::RemoveEdge { id } => {
                let Some(existing) = edge_map.remove(id) else {
                    errors.push(RuleViolation {
                        rule_id: "R1_VALID_TOPOLOGY".to_string(),
                        severity: RuleSeverity::Error,
                        message: format!("Cannot remove missing edge \"{id}\"."),
                        target_id: Some(id.clone()),
                    });
                    continue;
                };
                touched_units.insert(existing.source_id);
                touched_units.insert(existing.target_id);
                resolved_operations.push(op.clone());
            }
        }
    }

    // Build post-diff adjacency lists
    let mut incoming: BTreeMap<String, Vec<&Edge>> = BTreeMap::new();
    let mut outgoing: BTreeMap<String, Vec<&Edge>> = BTreeMap::new();
    for edge in edge_map.values() {
        incoming.entry(edge.target_id.clone()).or_default().push(edge);
        outgoing.entry(edge.source_id.clone()).or_default().push(edge);
    }

    // Phase 2: Epistemic & domain policy rules on touched units
    for unit_id in &touched_units {
        let Some(unit) = unit_map.get(unit_id) else {
            continue;
        };
        let inc = incoming.get(unit_id).map(Vec::as_slice).unwrap_or(&[]);
        let out = outgoing.get(unit_id).map(Vec::as_slice).unwrap_or(&[]);
        let dom_policy = policy_map.get(&unit.domain.to_lowercase()).copied();

        if unit.kind == UnitKind::Explanation {
            if unit.status == UnitStatus::Surviving {
                for e in inc.iter().filter(|e| e.kind == EdgeKind::Challenges) {
                    if let Some(challenger) = unit_map.get(&e.source_id) {
                        let resolved_status = matches!(
                            challenger.status,
                            UnitStatus::Resolved | UnitStatus::Archived
                        );
                        let has_resolves_edge = incoming
                            .get(&challenger.id)
                            .map(|edges| edges.iter().any(|ce| ce.kind == EdgeKind::Resolves))
                            .unwrap_or(false);

                        let is_blocking_finding = challenger.kind == UnitKind::Finding;
                        let is_fatal_criticism = challenger.kind == UnitKind::Criticism
                            && challenger.criticism_severity == Some(CriticismSeverity::Fatal);

                        if (is_blocking_finding || is_fatal_criticism)
                            && !resolved_status
                            && !has_resolves_edge
                        {
                            errors.push(RuleViolation {
                                rule_id: "R2_SURVIVING_NO_UNRESOLVED_CHALLENGE".to_string(),
                                severity: RuleSeverity::Error,
                                message: format!(
                                    "Explanation \"{}\" ({}) faces unresolved challenge \"{}\" ({}) and cannot be \"surviving\".",
                                    unit.title, unit.id, challenger.title, challenger.id
                                ),
                                target_id: Some(unit.id.clone()),
                            });
                        }
                    }
                }

                let has_support = inc.iter().any(|e| {
                    e.kind == EdgeKind::Supports
                        && unit_map
                            .get(&e.source_id)
                            .map(|u| matches!(u.kind, UnitKind::Finding | UnitKind::Procedure))
                            .unwrap_or(false)
                });
                if !has_support {
                    errors.push(RuleViolation {
                        rule_id: "R3_SURVIVING_REQUIRES_TEST".to_string(),
                        severity: RuleSeverity::Error,
                        message: format!(
                            "Explanation \"{}\" ({}) cannot claim \"surviving\" without at least one incoming \"supports\" edge from a finding or procedure.",
                            unit.title, unit.id
                        ),
                        target_id: Some(unit.id.clone()),
                    });
                }
            }

            let missing_forbids = unit.forbids.is_empty();
            let missing_scope = unit
                .scope
                .as_deref()
                .map(|s| s.trim().is_empty())
                .unwrap_or(true);
            if missing_forbids
                && unit.status == UnitStatus::Surviving
                && dom_policy
                    .map(|p| p.require_forbids_for_surviving)
                    .unwrap_or(false)
            {
                errors.push(RuleViolation {
                    rule_id: "R4_HARD_TO_VARY_LINT".to_string(),
                    severity: RuleSeverity::Error,
                    message: format!(
                        "Domain policy for \"{}\" requires explicit \"forbids\" on surviving explanation \"{}\".",
                        unit.domain, unit.id
                    ),
                    target_id: Some(unit.id.clone()),
                });
            } else if missing_forbids || missing_scope {
                warnings.push(RuleViolation {
                    rule_id: "R4_HARD_TO_VARY_LINT".to_string(),
                    severity: RuleSeverity::Warning,
                    message: format!(
                        "Explanation \"{}\" ({}) is missing explicit \"forbids\" or \"scope\".",
                        unit.title, unit.id
                    ),
                    target_id: Some(unit.id.clone()),
                });
            }
        }

        if unit.kind == UnitKind::Finding {
            let has_producer = inc.iter().any(|e| {
                e.kind == EdgeKind::Produced
                    && unit_map
                        .get(&e.source_id)
                        .map(|u| matches!(u.kind, UnitKind::Procedure | UnitKind::Artifact))
                        .unwrap_or(false)
            }) || out.iter().any(|e| {
                e.kind == EdgeKind::DependsOn
                    && unit_map
                        .get(&e.target_id)
                        .map(|u| matches!(u.kind, UnitKind::Procedure | UnitKind::Artifact))
                        .unwrap_or(false)
            });

            if !has_producer {
                warnings.push(RuleViolation {
                    rule_id: "R5_PROVENANCE_LINT".to_string(),
                    severity: RuleSeverity::Warning,
                    message: format!(
                        "Finding \"{}\" ({}) committed without link to a procedure or artifact.",
                        unit.title, unit.id
                    ),
                    target_id: Some(unit.id.clone()),
                });
            }

            if unit.measurements.is_empty()
                && dom_policy
                    .map(|p| p.require_measurements_for_findings)
                    .unwrap_or(false)
            {
                errors.push(RuleViolation {
                    rule_id: "R5_PROVENANCE_LINT".to_string(),
                    severity: RuleSeverity::Error,
                    message: format!(
                        "Domain policy for \"{}\" requires structured quantitative measurements on finding \"{}\".",
                        unit.domain, unit.id
                    ),
                    target_id: Some(unit.id.clone()),
                });
            }
        }

        if unit.kind == UnitKind::Procedure
            && dom_policy
                .map(|p| p.require_artifacts_for_procedures)
                .unwrap_or(false)
        {
            let has_artifact = !unit.artifacts.is_empty()
                || out.iter().any(|e| {
                    matches!(e.kind, EdgeKind::DependsOn | EdgeKind::Produced)
                        && unit_map
                            .get(&e.target_id)
                            .map(|u| u.kind == UnitKind::Artifact)
                            .unwrap_or(false)
                });
            if !has_artifact {
                errors.push(RuleViolation {
                    rule_id: "R5_PROVENANCE_LINT".to_string(),
                    severity: RuleSeverity::Error,
                    message: format!(
                        "Domain policy for \"{}\" requires an attached or linked artifact on procedure \"{}\".",
                        unit.domain, unit.id
                    ),
                    target_id: Some(unit.id.clone()),
                });
            }
        }
    }

    for degraded_id in &degraded_units {
        if let Some(inc) = incoming.get(degraded_id) {
            let status_str = unit_map
                .get(degraded_id)
                .map(|u| u.status.as_str())
                .unwrap_or("degraded");
            for edge in inc.iter().filter(|e| e.kind == EdgeKind::DependsOn) {
                if let Some(dep_unit) = unit_map.get(&edge.source_id) {
                    warnings.push(RuleViolation {
                        rule_id: "R6_IMPACT_PROPAGATION".to_string(),
                        severity: RuleSeverity::Warning,
                        message: format!(
                            "Downstream unit \"{}\" ({}) depends_on \"{}\" which transitioned to \"{}\".",
                            dep_unit.title, dep_unit.id, degraded_id, status_str
                        ),
                        target_id: Some(dep_unit.id.clone()),
                    });
                }
            }
        }
    }

    ValidationResult {
        valid: errors.is_empty(),
        errors,
        warnings,
        resolved_operations,
    }
}

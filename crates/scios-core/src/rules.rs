//! Turning a proposal into a signable payload, and applying a signed payload.
//!
//! `apply` is a pure function of the payload and the units it touches, so every
//! node replaying the same commits in the same order gets the same graph.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::crypto::is_blake3_hex;
use crate::model::*;
use crate::quantity::{measurement_error, parse_unit};

const R1: &str = "R1_VALID_STRUCTURE";
const R2: &str = "R2_OWNERSHIP";
const R3: &str = "R3_STATUS_IS_COMPUTED";
const R4: &str = "R4_TESTABILITY";
const R5: &str = "R5_PROVENANCE";
const R6: &str = "R6_COMPARABLE_MEASUREMENTS";
const R7: &str = "R7_REVIEW_INTEGRITY";

const MAX_OPERATIONS: usize = 5_000;
const MAX_TITLE: usize = 300;
const MAX_BODY: usize = 50_000;

pub fn epistemic_rules() -> Vec<RuleDefinition> {
    use RuleSeverity::{Error, Warning};
    [
        (R1, "Valid structure", Error, "IDs are unique and bound to their author's key, links point at existing units of a fitting kind, and unknown fields are rejected instead of silently dropped."),
        (R2, "Only authors edit their own work", Error, "Units and links can be changed or withdrawn only by the key that created them. Everyone else responds with a criticism, a review or a replication."),
        (R3, "Status is computed", Error, "Nobody sets a status. It follows from the evidence, so contradicting evidence is never refused and changes the status by itself."),
        (R4, "Testable explanations", Warning, "An explanation without `forbids` can't survive a test, so it stays a conjecture."),
        (R5, "Provenance", Warning, "Findings should name the procedure that produced them. Claims extracted from a publication must quote it."),
        (R6, "Comparable measurements", Warning, "Measurements need a known unit, a subject and an uncertainty (or a limit with a confidence level) before conflicts can be detected."),
        (R7, "Honest review", Error, "Reviews state what was checked and any competing interests, and nobody reviews their own work."),
    ]
    .into_iter()
    .map(|(id, name, severity, description)| RuleDefinition {
        id: id.to_string(),
        name: name.to_string(),
        description: description.to_string(),
        severity,
    })
    .collect()
}

fn violation(rule: &str, severity: RuleSeverity, target: Option<&str>, message: String) -> RuleViolation {
    RuleViolation {
        rule_id: rule.to_string(),
        severity,
        message,
        target_id: target.map(str::to_string),
    }
}

fn error(rule: &str, target: Option<&str>, message: impl Into<String>) -> RuleViolation {
    violation(rule, RuleSeverity::Error, target, message.into())
}

fn warning(rule: &str, target: &str, message: impl Into<String>) -> RuleViolation {
    violation(rule, RuleSeverity::Warning, Some(target), message.into())
}

/// Parse a proposal, naming any field that would otherwise be ignored.
pub fn parse_proposal(value: Value) -> Result<DiffProposal, Vec<RuleViolation>> {
    check_fields(&value, &["author", "author_kind", "message", "operations"])?;
    let proposal: DiffProposal = serde_json::from_value(value)
        .map_err(|e| vec![error(R1, None, format!("invalid proposal: {e}"))])?;
    check_author(&proposal.author)?;
    Ok(proposal)
}

/// Parse a signed payload with the same strictness, so nobody can sign a field
/// that other nodes would ignore.
pub fn parse_payload(text: &str) -> Result<CommitPayload, Vec<RuleViolation>> {
    let invalid = |e: String| vec![error(R1, None, format!("invalid payload: {e}"))];
    let value: Value = serde_json::from_str(text).map_err(|e| invalid(e.to_string()))?;
    check_fields(
        &value,
        &["format", "parents", "author", "author_key", "author_kind", "message", "operations", "created_at"],
    )?;
    let payload: CommitPayload = serde_json::from_value(value).map_err(|e| invalid(e.to_string()))?;
    check_author(&payload.author)?;
    // One spelling per instant, so timestamps sort as text on every node.
    match chrono::DateTime::parse_from_rfc3339(&payload.created_at) {
        Ok(t) if format_time(t.with_timezone(&chrono::Utc)) == payload.created_at => Ok(payload),
        _ => Err(invalid("created_at must look like 2026-01-31T12:00:00.000000Z".to_string())),
    }
}

pub fn format_time(time: chrono::DateTime<chrono::Utc>) -> String {
    time.to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
}

fn check_author(author: &str) -> Result<(), Vec<RuleViolation>> {
    let ok = !author.is_empty()
        && author.len() <= 100
        && author.trim() == author
        && !author.chars().any(char::is_control);
    if ok {
        Ok(())
    } else {
        Err(vec![error(R1, None, "author must be 1–100 characters without control characters.")])
    }
}

fn check_fields(value: &Value, top_level: &[&str]) -> Result<(), Vec<RuleViolation>> {
    let mut errors = Vec::new();
    let known = |fields: &[&str], object: &Value, place: &str, errors: &mut Vec<RuleViolation>| {
        for key in object.as_object().into_iter().flat_map(|o| o.keys()) {
            if fields.contains(&key.as_str()) || CONTENT_FIELDS.contains(&key.as_str()) && place.contains("_unit") {
                continue;
            }
            errors.push(if key == "status" {
                error(R3, None, format!("{place}: remove `status`. It is computed from the evidence."))
            } else {
                error(R1, None, format!("{place}: unknown field `{key}`."))
            });
        }
    };
    known(top_level, value, "proposal", &mut errors);
    for (i, op) in value["operations"].as_array().into_iter().flatten().enumerate() {
        let name = op["op"].as_str().unwrap_or("");
        let fields: &[&str] = match name {
            "add_unit" => &["op", "id", "kind"],
            "update_unit" => &["op", "id"],
            "retract" => &["op", "id", "reason"],
            "add_edge" => &["op", "id", "source_id", "target_id", "kind", "rationale", "outcome"],
            "remove_edge" => &["op", "id"],
            "set_profile" => &["op", "profile"],
            "vouch" => &["op", "key_id", "statement"],
            "revoke_vouch" => &["op", "key_id"],
            _ => {
                errors.push(error(R1, None, format!("operation {i}: unknown op \"{name}\".")));
                continue;
            }
        };
        known(fields, op, &format!("operation {i} ({name})"), &mut errors);
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= 80
        && slug.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `name.<12 hex>` where the suffix ties the ID to its author's key. Two people
/// can pick the same name on two nodes without ever colliding.
pub fn bound_id(slug: &str, key_id: &str) -> String {
    let hash = blake3::hash(format!("science-os-id-v2\n{key_id}\n{slug}").as_bytes()).to_hex();
    format!("{slug}.{}", &hash[..12])
}

pub fn slug_of(id: &str) -> &str {
    id.rsplit_once('.').map(|(slug, _)| slug).unwrap_or(id)
}

fn is_bound_id(id: &str, key_id: &str) -> bool {
    let slug = slug_of(id);
    valid_slug(slug) && bound_id(slug, key_id) == id
}

/// Every unit and link a list of operations mentions, as written.
pub fn references(operations: &[DiffOp]) -> (BTreeSet<String>, BTreeSet<String>) {
    let (mut units, mut edges) = (BTreeSet::new(), BTreeSet::new());
    let cites = |sections: &[Section], units: &mut BTreeSet<String>| {
        units.extend(sections.iter().flat_map(|s| s.cites.iter().cloned()));
    };
    for op in operations {
        match op {
            DiffOp::AddUnit { id, content, .. } => {
                units.extend(id.clone());
                cites(&content.sections, &mut units);
            }
            DiffOp::UpdateUnit { id, patch } => {
                units.insert(id.clone());
                cites(patch.sections.as_deref().unwrap_or(&[]), &mut units);
            }
            DiffOp::Retract { id, .. } => {
                units.insert(id.clone());
            }
            DiffOp::AddEdge { id, source_id, target_id, .. } => {
                units.insert(source_id.clone());
                units.insert(target_id.clone());
                edges.extend(id.clone());
            }
            DiffOp::RemoveEdge { id } => {
                edges.insert(id.clone());
            }
            DiffOp::SetProfile { .. } | DiffOp::Vouch { .. } | DiffOp::RevokeVouch { .. } => {}
        }
    }
    (units, edges)
}

/// Existing full IDs for each reference: the exact ID, or all with that short name.
pub type Candidates = BTreeMap<String, Vec<String>>;

fn resolve(raw: &str, key_id: &str, local: &BTreeMap<String, String>, existing: &Candidates) -> Result<String, String> {
    if let Some(full) = local.get(raw) {
        return Ok(full.clone());
    }
    let found = existing.get(raw).map(Vec::as_slice).unwrap_or(&[]);
    let own = bound_id(raw, key_id);
    match found {
        [] => Err(format!("\"{raw}\" does not exist.")),
        [only] => Ok(only.clone()),
        many if many.contains(&own) => Ok(own),
        many => Err(format!("\"{raw}\" is ambiguous. Use one of: {}.", many.join(", "))),
    }
}

/// Give every new unit and link its final ID and resolve every reference.
pub fn prepare(
    proposal: &DiffProposal,
    key_id: &str,
    parents: Vec<String>,
    now: &str,
    units: &Candidates,
    edges: &Candidates,
) -> Result<CommitPayload, Vec<RuleViolation>> {
    let mut errors = Vec::new();
    let mut local = BTreeMap::new();
    let mut new_ids = Vec::new();

    for (i, op) in proposal.operations.iter().enumerate() {
        let (id, prefix) = match op {
            DiffOp::AddUnit { id, kind, .. } => (id, &kind.as_str()[..3]),
            DiffOp::AddEdge { id, .. } => (id, "edg"),
            _ => {
                new_ids.push(None);
                continue;
            }
        };
        let slug = match id {
            Some(raw) if is_bound_id(raw, key_id) => slug_of(raw).to_string(),
            Some(raw) => raw.clone(),
            None => {
                let seed = format!("{key_id}\n{now}\n{i}\n{}", proposal.message);
                format!("{prefix}_{}", &blake3::hash(seed.as_bytes()).to_hex()[..10])
            }
        };
        if !valid_slug(&slug) {
            errors.push(error(R1, Some(&slug), format!("\"{slug}\" is not a valid ID: use up to 80 letters, digits, `_` or `-`.")));
        }
        let full = bound_id(&slug, key_id);
        if matches!(op, DiffOp::AddUnit { .. }) {
            local.insert(slug, full.clone());
        }
        new_ids.push(Some(full));
    }

    let mut lookup = |raw: &String, existing: &Candidates| {
        resolve(raw, key_id, &local, existing).unwrap_or_else(|message| {
            errors.push(error(R1, Some(raw), message));
            raw.clone()
        })
    };
    let no_locals_edges = edges;
    let mut operations = Vec::with_capacity(proposal.operations.len());
    for (op, new_id) in proposal.operations.iter().zip(new_ids) {
        let mut op = op.clone();
        match &mut op {
            DiffOp::AddUnit { id, content, .. } => {
                *id = new_id;
                for cite in content.sections.iter_mut().flat_map(|s| s.cites.iter_mut()) {
                    *cite = lookup(cite, units);
                }
            }
            DiffOp::UpdateUnit { id, patch } => {
                *id = lookup(id, units);
                for cite in patch.sections.iter_mut().flatten().flat_map(|s| s.cites.iter_mut()) {
                    *cite = lookup(cite, units);
                }
            }
            DiffOp::Retract { id, .. } => *id = lookup(id, units),
            DiffOp::AddEdge { id, source_id, target_id, .. } => {
                *id = new_id;
                *source_id = lookup(source_id, units);
                *target_id = lookup(target_id, units);
            }
            DiffOp::RemoveEdge { id } => *id = lookup(id, no_locals_edges),
            DiffOp::SetProfile { .. } | DiffOp::Vouch { .. } | DiffOp::RevokeVouch { .. } => {}
        }
        operations.push(op);
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(CommitPayload {
        format: FORMAT_VERSION,
        parents,
        author: proposal.author.clone(),
        author_key: key_id.to_string(),
        author_kind: proposal.author_kind,
        message: proposal.message.clone(),
        operations,
        created_at: now.to_string(),
    })
}

/// Whether a payload says what its author asked for. When another machine
/// prepared the payload, check this before signing it.
pub fn matches_proposal(payload: &CommitPayload, proposal: &DiffProposal, key_id: &str) -> bool {
    payload.format == FORMAT_VERSION
        && payload.author_key == key_id
        && payload.author == proposal.author
        && payload.author_kind == proposal.author_kind
        && payload.message == proposal.message
        && payload.operations.len() == proposal.operations.len()
        && payload.operations.iter().zip(&proposal.operations).all(|(a, b)| same_operation(a.clone(), b.clone()))
}

/// The server may complete a short name, but a full ID has to come back as given.
/// Otherwise it could point a review at another unit with the same short name.
fn same_reference(completed: &str, given: &str) -> bool {
    completed == given || (!given.contains('.') && slug_of(completed) == given)
}

fn same_operation(mut completed: DiffOp, mut given: DiffOp) -> bool {
    /// Take out every ID, leaving the rest to be compared as a whole.
    fn take_ids(op: &mut DiffOp) -> (Option<String>, Vec<String>) {
        fn cites(sections: &mut [Section]) -> Vec<String> {
            sections.iter_mut().flat_map(|s| std::mem::take(&mut s.cites)).collect()
        }
        match op {
            DiffOp::AddUnit { id, content, .. } => (id.take(), cites(&mut content.sections)),
            DiffOp::UpdateUnit { id, patch } => {
                let mut ids = vec![std::mem::take(id)];
                ids.extend(cites(patch.sections.as_deref_mut().unwrap_or_default()));
                (None, ids)
            }
            DiffOp::AddEdge { id, source_id, target_id, .. } => {
                (id.take(), vec![std::mem::take(source_id), std::mem::take(target_id)])
            }
            DiffOp::Retract { id, .. } | DiffOp::RemoveEdge { id } => (None, vec![std::mem::take(id)]),
            DiffOp::SetProfile { .. } | DiffOp::Vouch { .. } | DiffOp::RevokeVouch { .. } => (None, Vec::new()),
        }
    }
    let count = |op: &DiffOp| match op {
        DiffOp::AddUnit { content, .. } => content.sections.iter().map(|s| s.cites.len()).collect(),
        DiffOp::UpdateUnit { patch, .. } => patch.sections.iter().flatten().map(|s| s.cites.len()).collect(),
        _ => Vec::new(),
    };
    if count(&completed) != count(&given) {
        return false;
    }
    let (new_a, ids_a) = take_ids(&mut completed);
    let (new_b, ids_b) = take_ids(&mut given);
    completed == given
        && ids_a.len() == ids_b.len()
        && ids_a.iter().zip(&ids_b).all(|(a, b)| same_reference(a, b))
        // An ID the author didn't choose is generated, so there is nothing to compare.
        && new_b.is_none_or(|b| new_a.is_some_and(|a| same_reference(&a, &b)))
}

/// The effect of one commit.
#[derive(Debug, Default)]
pub struct Changes {
    pub units: BTreeMap<String, Unit>,
    pub added_edges: BTreeMap<String, Edge>,
    pub removed_edges: BTreeSet<String>,
    pub profile: Option<Profile>,
    pub vouches: Vec<(String, String)>,
    pub revoked: Vec<String>,
}

fn is_web_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

/// A path that stays inside the directory a run is unpacked into.
pub fn is_safe_relative_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.contains(':')
        && path.split('/').all(|part| !part.is_empty() && part != "." && part != "..")
}

fn check_content(id: &str, kind: UnitKind, c: &UnitContent, errors: &mut Vec<RuleViolation>) {
    let mut fail = |rule: &str, message: String| errors.push(error(rule, Some(id), message));
    if c.title.trim().is_empty() || c.title.chars().count() > MAX_TITLE {
        fail(R1, format!("title must be 1–{MAX_TITLE} characters."));
    }
    if c.body.chars().count() > MAX_BODY {
        fail(R1, format!("body is longer than {MAX_BODY} characters. Attach an artifact instead."));
    }
    for m in &c.measurements {
        if let Some(message) = measurement_error(m) {
            fail(R6, message);
        }
    }
    for a in &c.artifacts {
        if a.blake3.as_deref().is_some_and(|h| !is_blake3_hex(h)) {
            fail(R5, format!("artifact \"{}\": blake3 must be the full 64-character digest.", a.label));
        }
        let allowed = ["https://", "http://", "blake3:", "doi:", "git+https://", "swh:"];
        if !allowed.iter().any(|p| a.uri.to_ascii_lowercase().starts_with(p)) {
            fail(R5, format!("artifact \"{}\": uri must start with one of {}.", a.label, allowed.join(", ")));
        }
    }
    for s in &c.sources {
        if s.url.as_deref().is_some_and(|u| !is_web_url(u)) {
            fail(R5, format!("source {}:{}: url must be http(s).", s.scheme, s.id));
        }
    }
    if c.origin == Origin::Extracted
        && !c.sources.iter().any(|s| s.quote.as_deref().is_some_and(|q| !q.trim().is_empty()))
    {
        fail(R5, "an extracted claim needs a source with a verbatim `quote`.".to_string());
    }
    match (&c.review, kind == UnitKind::Review) {
        (None, true) => fail(R7, "a review needs a `review` report.".to_string()),
        (Some(_), false) => fail(R7, "only review units carry a `review` report.".to_string()),
        (Some(r), true) => {
            if r.checked.is_empty() {
                fail(R7, "say what you checked.".to_string());
            }
            if r.competing_interests.trim().is_empty() {
                fail(R7, "declare competing interests, or write \"none\".".to_string());
            }
        }
        (None, false) => {}
    }
    if let Some(q) = &c.asks {
        if kind != UnitKind::Problem {
            fail(R1, "only problems carry `asks`.".to_string());
        }
        if q.metric.trim().is_empty() || q.subject.trim().is_empty() {
            fail(R1, "`asks` needs a metric and a subject.".to_string());
        }
    }
    if (kind == UnitKind::Argument) == c.sections.is_empty() {
        fail(R1, "`sections` are required for arguments and only allowed there.".to_string());
    }
    if let Some(run) = &c.run {
        if kind != UnitKind::Procedure {
            fail(R5, "only procedures carry a `run`.".to_string());
        }
        if run.command.is_empty() {
            fail(R5, "`run.command` is empty.".to_string());
        }
        for path in run.inputs.iter().map(|i| &i.path).chain([&run.results_path]) {
            if !is_safe_relative_path(path) {
                fail(R5, format!("run path \"{path}\" must be relative and stay inside the run directory."));
            }
        }
        if run.inputs.iter().any(|i| !is_blake3_hex(&i.blake3)) {
            fail(R5, "run inputs need a full blake3 digest.".to_string());
        }
    }
}

fn check_link(kind: EdgeKind, source: &Unit, target: &Unit, key: &str) -> Option<(&'static str, String)> {
    use UnitKind::*;
    let fits = match kind {
        EdgeKind::Produced => source.kind == Procedure && matches!(target.kind, Finding | Artifact),
        EdgeKind::Reviews => source.kind == Review && target.kind != Review,
        EdgeKind::Replicates => source.kind == Finding && target.kind == Finding,
        EdgeKind::Supersedes => source.kind == target.kind,
        EdgeKind::Resolves => matches!(target.kind, Criticism | Finding | Problem),
        EdgeKind::Challenges => matches!(source.kind, Finding | Criticism | Explanation),
        EdgeKind::Supports | EdgeKind::DependsOn | EdgeKind::RelatesTo => true,
    };
    if !fits {
        return Some((R1, format!("a {} can't have a \"{}\" link to a {}.", source.kind.as_str(), kind.as_str(), target.kind.as_str())));
    }
    if matches!(kind, EdgeKind::Reviews | EdgeKind::Replicates) && source.author_key != key {
        return Some((R2, format!("only its author can point \"{}\" at something.", source.title)));
    }
    if kind == EdgeKind::Reviews && target.author_key == key {
        return Some((R7, "you can't review your own work.".to_string()));
    }
    None
}

/// Apply a payload to the units and edges it references. Any error rejects the
/// whole commit.
pub fn apply(
    payload: &CommitPayload,
    existing_units: &BTreeMap<String, Unit>,
    existing_edges: &BTreeMap<String, Edge>,
) -> Result<Changes, Vec<RuleViolation>> {
    let mut errors = Vec::new();
    let mut out = Changes::default();
    let key = payload.author_key.as_str();
    if payload.format != FORMAT_VERSION {
        return Err(vec![error(R1, None, format!("unsupported payload format {}.", payload.format))]);
    }
    if payload.operations.is_empty() || payload.operations.len() > MAX_OPERATIONS {
        return Err(vec![error(R1, None, format!("a commit needs 1–{MAX_OPERATIONS} operations."))]);
    }

    let mut checked = BTreeSet::new();
    for op in &payload.operations {
        match op {
            DiffOp::AddUnit { id, kind, content } => {
                let id = id.clone().unwrap_or_default();
                if !is_bound_id(&id, key) {
                    errors.push(error(R1, Some(&id), format!("\"{id}\" is not an ID of this author.")));
                } else if existing_units.contains_key(&id) || out.units.contains_key(&id) {
                    errors.push(error(R1, Some(&id), format!("\"{id}\" already exists. Use update_unit.")));
                } else {
                    checked.insert(id.clone());
                    out.units.insert(
                        id.clone(),
                        Unit {
                            id,
                            content_hash: String::new(),
                            kind: *kind,
                            content: (**content).clone(),
                            status: UnitStatus::Active,
                            evidence: EvidenceLevel::Unreviewed,
                            trust: TrustSummary::default(),
                            retraction_reason: None,
                            cited_versions: BTreeMap::new(),
                            author: payload.author.clone(),
                            author_key: key.to_string(),
                            author_kind: payload.author_kind,
                            version: 1,
                            created_at: payload.created_at.clone(),
                            updated_at: payload.created_at.clone(),
                        },
                    );
                }
            }
            DiffOp::UpdateUnit { id, .. } | DiffOp::Retract { id, .. } => {
                let Some(unit) = out.units.get(id).or_else(|| existing_units.get(id)) else {
                    errors.push(error(R1, Some(id), format!("\"{id}\" does not exist.")));
                    continue;
                };
                if unit.author_key != key {
                    errors.push(error(R2, Some(id), format!(
                        "\"{}\" belongs to {}. Respond with a criticism, review or replication instead.",
                        unit.title, unit.author
                    )));
                    continue;
                }
                if !unit.is_live() {
                    errors.push(error(R2, Some(id), "a retracted unit can't be changed."));
                    continue;
                }
                let mut unit = unit.clone();
                match op {
                    DiffOp::UpdateUnit { patch, .. } => patch.apply(&mut unit.content),
                    DiffOp::Retract { reason, .. } if reason.trim().is_empty() => {
                        errors.push(error(R2, Some(id), "a retraction needs a reason."));
                    }
                    DiffOp::Retract { reason, .. } => unit.retraction_reason = Some(reason.clone()),
                    _ => unreachable!("matched above"),
                }
                unit.version += 1;
                unit.updated_at = payload.created_at.clone();
                checked.insert(id.clone());
                out.units.insert(id.clone(), unit);
            }
            DiffOp::AddEdge { id, source_id, target_id, kind, rationale, outcome } => {
                let id = id.clone().unwrap_or_default();
                if !is_bound_id(&id, key) {
                    errors.push(error(R1, Some(&id), format!("\"{id}\" is not an ID of this author.")));
                    continue;
                }
                if existing_edges.contains_key(&id) || out.added_edges.contains_key(&id) {
                    errors.push(error(R1, Some(&id), format!("link \"{id}\" already exists.")));
                    continue;
                }
                let find = |id: &String| out.units.get(id).or_else(|| existing_units.get(id));
                let (Some(source), Some(target)) = (find(source_id), find(target_id)) else {
                    errors.push(error(R1, Some(&id), format!("link {source_id} → {target_id}: both units must exist.")));
                    continue;
                };
                if source_id == target_id {
                    errors.push(error(R1, Some(source_id), "a unit can't link to itself."));
                    continue;
                }
                if outcome.is_some() && *kind != EdgeKind::Replicates {
                    errors.push(error(R1, Some(&id), "`outcome` only applies to `replicates`."));
                    continue;
                }
                if let Some((rule, message)) = check_link(*kind, source, target, key) {
                    errors.push(error(rule, Some(source_id), message));
                    continue;
                }
                let mut edge = Edge {
                    id: id.clone(),
                    content_hash: String::new(),
                    source_id: source_id.clone(),
                    target_id: target_id.clone(),
                    kind: *kind,
                    rationale: rationale.clone(),
                    outcome: *outcome,
                    source_version: source.version,
                    target_version: target.version,
                    author: payload.author.clone(),
                    author_key: key.to_string(),
                    author_kind: payload.author_kind,
                    created_at: payload.created_at.clone(),
                };
                edge.content_hash = hash_edge(&edge);
                out.added_edges.insert(id, edge);
            }
            DiffOp::RemoveEdge { id } => match existing_edges.get(id) {
                None => errors.push(error(R1, Some(id), format!("link \"{id}\" does not exist."))),
                Some(e) if e.author_key != key => errors.push(error(R2, Some(id), format!(
                    "this \"{}\" link was made by {}. To answer it, add a `resolves` link.",
                    e.kind.as_str(), e.author
                ))),
                Some(_) => {
                    out.removed_edges.insert(id.clone());
                }
            },
            DiffOp::SetProfile { profile } => out.profile = Some(profile.clone()),
            DiffOp::Vouch { key_id, .. } if key_id == key => {
                errors.push(error(R7, None, "you can't vouch for yourself."));
            }
            DiffOp::Vouch { key_id, statement } => out.vouches.push((key_id.clone(), statement.clone())),
            DiffOp::RevokeVouch { key_id } => out.revoked.push(key_id.clone()),
        }
    }

    for id in &checked {
        let unit = &out.units[id];
        check_content(id, unit.kind, &unit.content, &mut errors);
        for cite in unit.sections.iter().flat_map(|s| &s.cites) {
            if !existing_units.contains_key(cite) && !out.units.contains_key(cite) {
                errors.push(error(R1, Some(id), format!("cites \"{cite}\", which does not exist.")));
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let versions: BTreeMap<String, u64> = out
        .units
        .values()
        .flat_map(|u| u.sections.iter().flat_map(|s| s.cites.iter().cloned()))
        .filter_map(|id| {
            let unit = out.units.get(&id).or_else(|| existing_units.get(&id))?;
            Some((id, unit.version))
        })
        .collect();
    for unit in out.units.values_mut() {
        if checked.contains(&unit.id) {
            let cites = unit.content.sections.iter().flat_map(|s| s.cites.iter().cloned());
            unit.cited_versions = cites.filter_map(|id| versions.get(&id).map(|v| (id, *v))).collect();
        }
        unit.content_hash = hash_unit(unit);
    }
    Ok(out)
}

/// Advice, and local policy. Policies differ between nodes, so they are checked
/// when a node accepts new work and never while replaying history.
pub fn lint(
    changes: &Changes,
    existing_edges: &BTreeMap<String, Edge>,
    policies: &[DomainPolicy],
) -> (Vec<RuleViolation>, Vec<RuleViolation>) {
    let (mut errors, mut warnings) = (Vec::new(), Vec::new());
    for unit in changes.units.values().filter(|u| u.is_live()) {
        let policy = policies.iter().find(|p| p.domain.eq_ignore_ascii_case(&unit.domain));
        let mut warn = |rule: &str, message: String| warnings.push(warning(rule, &unit.id, message));
        match unit.kind {
            UnitKind::Explanation => {
                if unit.forbids.is_empty() {
                    warn(R4, format!("\"{}\" forbids nothing, so it stays a conjecture whatever supports it.", unit.title));
                } else if unit.scope.as_deref().unwrap_or("").trim().is_empty() {
                    warn(R4, format!("\"{}\" doesn't say where it applies (`scope`).", unit.title));
                }
            }
            UnitKind::Finding => {
                let has_producer = changes
                    .added_edges
                    .values()
                    .chain(existing_edges.values())
                    .any(|e| e.kind == EdgeKind::Produced && e.target_id == unit.id);
                if !has_producer && unit.origin == Origin::Original {
                    warn(R5, format!("\"{}\" doesn't say which procedure produced it.", unit.title));
                }
                if unit.measurements.is_empty() && policy.is_some_and(|p| p.require_measurements_for_findings) {
                    errors.push(error(R6, Some(&unit.id), format!("this node requires measurements on findings in \"{}\".", unit.domain)));
                }
            }
            UnitKind::Procedure
                if unit.artifacts.is_empty()
                    && unit.run.is_none()
                    && policy.is_some_and(|p| p.require_artifacts_for_procedures) =>
            {
                errors.push(error(R5, Some(&unit.id), format!("this node requires an artifact or run on procedures in \"{}\".", unit.domain)));
            }
            UnitKind::Review if !changes.added_edges.values().any(|e| e.source_id == unit.id) && unit.version == 1 => {
                warn(R7, "this review isn't linked to anything (`reviews`).".to_string());
            }
            _ => {}
        }
        for m in &unit.measurements {
            let mut missing = Vec::new();
            if parse_unit(&m.unit).is_none() {
                missing.push(format!("a standard unit (\"{}\" isn't one)", m.unit));
            }
            if m.subject.as_deref().unwrap_or("").trim().is_empty() {
                missing.push("a subject".to_string());
            }
            match m.bound {
                Bound::Point if m.uncertainty.is_none() && m.systematic.is_none() => missing.push("an uncertainty".to_string()),
                Bound::Point => {}
                _ if m.confidence.is_none() => missing.push("a confidence level".to_string()),
                _ => {}
            }
            if !missing.is_empty() {
                warn(R6, format!("\"{}\" can't be fully compared without {}.", m.metric, missing.join(" and ")));
            }
        }
    }
    (errors, warnings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unknown_fields_and_status_are_named() {
        let errors = parse_proposal(json!({
            "author": "a", "message": "m",
            "operations": [{"op": "add_unit", "kind": "finding", "title": "t", "body": "b",
                            "status": "surviving", "measurment": []}]
        }))
        .unwrap_err();
        assert!(errors.iter().any(|e| e.rule_id == R3));
        assert!(errors.iter().any(|e| e.message.contains("measurment")));
    }

    #[test]
    fn ids_are_bound_to_keys() {
        let id = bound_id("exp", "k1");
        assert!(is_bound_id(&id, "k1"));
        assert!(!is_bound_id(&id, "k2"));
        assert!(!is_bound_id("exp", "k1"));
    }

    #[test]
    fn a_tampered_payload_is_noticed_before_signing() {
        let proposal = DiffProposal {
            author: "a".into(),
            author_kind: AuthorKind::Human,
            message: "m".into(),
            operations: vec![
                DiffOp::add_unit("x", UnitKind::Finding, UnitContent::new("t", "b")),
                DiffOp::add_edge("x", EdgeKind::Supports, "theory", "why"),
            ],
        };
        let known = Candidates::from([("theory".to_string(), vec![bound_id("theory", "k2")])]);
        let good = prepare(&proposal, "k1", vec![], "now", &known, &Candidates::new()).unwrap();
        assert!(matches_proposal(&good, &proposal, "k1"));
        assert!(!matches_proposal(&good, &proposal, "k2"));
        let mut extra = good.clone();
        extra.operations.push(DiffOp::RevokeVouch { key_id: "k9".into() });
        assert!(!matches_proposal(&extra, &proposal, "k1"));

        // A full ID can't be swapped for another unit with the same short name.
        let mut full = proposal.clone();
        full.operations[1] = DiffOp::add_edge("x", EdgeKind::Supports, &bound_id("theory", "k2"), "why");
        assert!(matches_proposal(&good, &full, "k1"));
        let mut swapped = good.clone();
        swapped.operations[1] = DiffOp::add_edge(&bound_id("x", "k1"), EdgeKind::Supports, &bound_id("theory", "k3"), "why");
        assert!(!matches_proposal(&swapped, &full, "k1"));
        let mut edited = good.clone();
        if let DiffOp::AddUnit { content, .. } = &mut edited.operations[0] {
            content.body = "something else".into();
        }
        assert!(!matches_proposal(&edited, &proposal, "k1"));
    }

    #[test]
    fn run_paths_cannot_escape() {
        for bad in ["", "/etc/passwd", "../x", "a/../../b", "a//b", "C:x", "a\\b", "./a"] {
            assert!(!is_safe_relative_path(bad), "{bad}");
        }
        assert!(is_safe_relative_path("data/in.csv"));
    }
}

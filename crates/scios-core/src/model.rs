use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::crypto::PqSignature;

/// The 6 minimal epistemic and exploratory unit primitives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnitKind {
    Problem,
    Procedure,
    Finding,
    Explanation,
    Criticism,
    Artifact,
}

impl UnitKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            UnitKind::Problem => "problem",
            UnitKind::Procedure => "procedure",
            UnitKind::Finding => "finding",
            UnitKind::Explanation => "explanation",
            UnitKind::Criticism => "criticism",
            UnitKind::Artifact => "artifact",
        }
    }
}

/// Fallibilist lifecycle statuses (no "confirmed" or "proven" state).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnitStatus {
    Active,
    Resolved,
    Conjecture,
    Surviving,
    Contested,
    Superseded,
    Refuted,
    Archived,
}

impl UnitStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            UnitStatus::Active => "active",
            UnitStatus::Resolved => "resolved",
            UnitStatus::Conjecture => "conjecture",
            UnitStatus::Surviving => "surviving",
            UnitStatus::Contested => "contested",
            UnitStatus::Superseded => "superseded",
            UnitStatus::Refuted => "refuted",
            UnitStatus::Archived => "archived",
        }
    }

    pub fn is_valid_for(&self, kind: UnitKind) -> bool {
        match kind {
            UnitKind::Explanation => matches!(
                self,
                UnitStatus::Conjecture
                    | UnitStatus::Surviving
                    | UnitStatus::Contested
                    | UnitStatus::Superseded
                    | UnitStatus::Refuted
                    | UnitStatus::Archived
            ),
            UnitKind::Problem
            | UnitKind::Procedure
            | UnitKind::Finding
            | UnitKind::Criticism
            | UnitKind::Artifact => {
                matches!(
                    self,
                    UnitStatus::Active | UnitStatus::Resolved | UnitStatus::Archived
                )
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CriticismSeverity {
    Minor,
    Substantive,
    Fatal,
}

impl CriticismSeverity {
    pub fn as_str(&self) -> &'static str {
        match self {
            CriticismSeverity::Minor => "minor",
            CriticismSeverity::Substantive => "substantive",
            CriticismSeverity::Fatal => "fatal",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthorKind {
    Human,
    Agent,
    System,
}

impl Default for AuthorKind {
    fn default() -> Self {
        AuthorKind::Agent
    }
}

impl AuthorKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            AuthorKind::Human => "human",
            AuthorKind::Agent => "agent",
            AuthorKind::System => "system",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactRef {
    pub label: String,
    pub kind: String,
    pub uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blake3: Option<String>,
}

/// Structured external scientific provenance (arXiv, DOI, GitHub, Zenodo, URL).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SourceRef {
    pub scheme: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// Structured quantitative measurement for empirical grounding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Measurement {
    pub metric: String,
    pub value: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uncertainty: Option<f64>,
    pub unit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conditions: Option<String>,
}

/// 7 irreducible epistemic and exploratory edge kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind {
    Produced,
    Supports,
    Challenges,
    Resolves,
    Supersedes,
    DependsOn,
    RelatesTo,
}

impl EdgeKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            EdgeKind::Produced => "produced",
            EdgeKind::Supports => "supports",
            EdgeKind::Challenges => "challenges",
            EdgeKind::Resolves => "resolves",
            EdgeKind::Supersedes => "supersedes",
            EdgeKind::DependsOn => "depends_on",
            EdgeKind::RelatesTo => "relates_to",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Unit {
    pub id: String,
    pub content_hash: String,
    pub kind: UnitKind,
    pub title: String,
    pub body: String,
    pub status: UnitStatus,
    pub domain: String,
    #[serde(default)]
    pub tags: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default)]
    pub assumptions: Vec<String>,
    #[serde(default)]
    pub forbids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub criticism_severity: Option<CriticismSeverity>,
    #[serde(default)]
    pub measurements: Vec<Measurement>,
    #[serde(default)]
    pub artifacts: Vec<ArtifactRef>,
    #[serde(default)]
    pub sources: Vec<SourceRef>,
    #[serde(default)]
    pub metadata: BTreeMap<String, Value>,
    pub author: String,
    pub author_kind: AuthorKind,
    pub version: u64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Edge {
    pub id: String,
    pub content_hash: String,
    pub source_id: String,
    pub target_id: String,
    pub kind: EdgeKind,
    pub rationale: String,
    pub weight: f64,
    pub author: String,
    pub author_kind: AuthorKind,
    pub created_at: String,
}

fn default_domain() -> String {
    "general".to_string()
}

fn default_weight() -> f64 {
    1.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DiffOp {
    AddUnit {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        kind: UnitKind,
        title: String,
        body: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<UnitStatus>,
        #[serde(default = "default_domain")]
        domain: String,
        #[serde(default)]
        tags: BTreeSet<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<String>,
        #[serde(default)]
        assumptions: Vec<String>,
        #[serde(default)]
        forbids: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        criticism_severity: Option<CriticismSeverity>,
        #[serde(default)]
        measurements: Vec<Measurement>,
        #[serde(default)]
        artifacts: Vec<ArtifactRef>,
        #[serde(default)]
        sources: Vec<SourceRef>,
        #[serde(default)]
        metadata: BTreeMap<String, Value>,
    },
    UpdateUnit {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        body: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<UnitStatus>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        domain: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tags: Option<BTreeSet<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        assumptions: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        forbids: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        criticism_severity: Option<CriticismSeverity>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        measurements: Option<Vec<Measurement>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        artifacts: Option<Vec<ArtifactRef>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sources: Option<Vec<SourceRef>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        metadata: Option<BTreeMap<String, Value>>,
    },
    AddEdge {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        source_id: String,
        target_id: String,
        kind: EdgeKind,
        rationale: String,
        #[serde(default = "default_weight")]
        weight: f64,
    },
    RemoveEdge {
        id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiffProposal {
    pub author: String,
    #[serde(default)]
    pub author_kind: AuthorKind,
    pub message: String,
    pub operations: Vec<DiffOp>,
}

/// Multi-parent Merkle DAG commit with NIST FIPS 204 ML-DSA-65 signature.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiffCommit {
    pub id: String,
    #[serde(default)]
    pub parents: Vec<String>,
    pub author: String,
    pub author_kind: AuthorKind,
    pub message: String,
    pub operations: Vec<DiffOp>,
    #[serde(default)]
    pub warnings: Vec<RuleViolation>,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<PqSignature>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomainPolicy {
    pub domain: String,
    #[serde(default)]
    pub require_measurements_for_findings: bool,
    #[serde(default)]
    pub require_artifacts_for_procedures: bool,
    #[serde(default)]
    pub require_forbids_for_surviving: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GraphSnapshot {
    pub units: Vec<Unit>,
    pub edges: Vec<Edge>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SyncBundle {
    pub commits: Vec<DiffCommit>,
    pub units: Vec<Unit>,
    pub edges: Vec<Edge>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleSeverity {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleDefinition {
    pub id: String,
    pub name: String,
    pub description: String,
    pub severity: RuleSeverity,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleViolation {
    pub rule_id: String,
    pub severity: RuleSeverity,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ValidationResult {
    pub valid: bool,
    pub errors: Vec<RuleViolation>,
    pub warnings: Vec<RuleViolation>,
    pub resolved_operations: Vec<DiffOp>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProblemKind {
    UnresolvedChallenge,
    UnexplainedFinding,
    EasyToVaryExplanation,
    UnexploredBridge,
    OpenProblem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProblemSeverity {
    High,
    Medium,
    Low,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProblemSituation {
    pub id: String,
    pub kind: ProblemKind,
    pub severity: ProblemSeverity,
    pub title: String,
    pub description: String,
    pub unit_ids: Vec<String>,
}

/// Objective, non-gameable graph facts for an explanation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplanatoryStats {
    pub explanation_id: String,
    pub title: String,
    pub status: UnitStatus,
    pub primary_domain: String,
    pub domains_connected: BTreeSet<String>,
    pub supporting_findings: usize,
    pub unresolved_challenges: usize,
    pub criticisms_resolved: usize,
    pub has_falsifiers: bool,
    pub has_assumptions: bool,
}

#[derive(Serialize)]
struct UnitHashInput<'a> {
    id: &'a str,
    kind: UnitKind,
    title: &'a str,
    body: &'a str,
    status: UnitStatus,
    domain: &'a str,
    tags: &'a BTreeSet<String>,
    scope: &'a Option<String>,
    assumptions: &'a [String],
    forbids: &'a [String],
    criticism_severity: &'a Option<CriticismSeverity>,
    measurements: &'a [Measurement],
    artifacts: &'a [ArtifactRef],
    sources: &'a [SourceRef],
    metadata: &'a BTreeMap<String, Value>,
    author: &'a str,
    author_kind: AuthorKind,
    version: u64,
    created_at: &'a str,
    updated_at: &'a str,
}

pub fn hash_unit_payload(unit: &Unit) -> String {
    let input = UnitHashInput {
        id: &unit.id,
        kind: unit.kind,
        title: &unit.title,
        body: &unit.body,
        status: unit.status,
        domain: &unit.domain,
        tags: &unit.tags,
        scope: &unit.scope,
        assumptions: &unit.assumptions,
        forbids: &unit.forbids,
        criticism_severity: &unit.criticism_severity,
        measurements: &unit.measurements,
        artifacts: &unit.artifacts,
        sources: &unit.sources,
        metadata: &unit.metadata,
        author: &unit.author,
        author_kind: unit.author_kind,
        version: unit.version,
        created_at: &unit.created_at,
        updated_at: &unit.updated_at,
    };
    let bytes = serde_json::to_vec(&input).expect("canonical unit serialization cannot fail");
    blake3::hash(&bytes).to_hex().to_string()
}

#[derive(Serialize)]
struct EdgeHashInput<'a> {
    id: &'a str,
    source_id: &'a str,
    target_id: &'a str,
    kind: EdgeKind,
    rationale: &'a str,
    weight: f64,
    author: &'a str,
    author_kind: AuthorKind,
    created_at: &'a str,
}

pub fn hash_edge_payload(edge: &Edge) -> String {
    let input = EdgeHashInput {
        id: &edge.id,
        source_id: &edge.source_id,
        target_id: &edge.target_id,
        kind: edge.kind,
        rationale: &edge.rationale,
        weight: edge.weight,
        author: &edge.author,
        author_kind: edge.author_kind,
        created_at: &edge.created_at,
    };
    let bytes = serde_json::to_vec(&input).expect("canonical edge serialization cannot fail");
    blake3::hash(&bytes).to_hex().to_string()
}

#[derive(Serialize)]
struct CommitHashInput<'a> {
    parents: &'a [String],
    author: &'a str,
    author_kind: AuthorKind,
    message: &'a str,
    operations: &'a [DiffOp],
    warnings: &'a [RuleViolation],
    created_at: &'a str,
}

pub fn hash_commit_payload(commit: &DiffCommit) -> String {
    let input = CommitHashInput {
        parents: &commit.parents,
        author: &commit.author,
        author_kind: commit.author_kind,
        message: &commit.message,
        operations: &commit.operations,
        warnings: &commit.warnings,
        created_at: &commit.created_at,
    };
    let bytes = serde_json::to_vec(&input).expect("canonical commit serialization cannot fail");
    blake3::hash(&bytes).to_hex().to_string()
}

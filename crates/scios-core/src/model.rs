use std::collections::{BTreeMap, BTreeSet};
use std::ops::Deref;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::crypto::PqSignature;

/// Version of the signed payload format. Bump on any change that alters how a
/// payload is interpreted during replay.
pub const FORMAT_VERSION: u32 = 2;

macro_rules! string_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
        pub enum $name {
            $($(#[$vmeta])* #[serde(rename = $text)] $variant),+
        }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            pub fn as_str(&self) -> &'static str {
                match self { $($name::$variant => $text),+ }
            }

            pub fn parse(text: &str) -> Option<Self> {
                match text { $($text => Some($name::$variant),)+ _ => None }
            }
        }
    };
}
pub(crate) use string_enum;

string_enum! {
    /// The unit primitives. `review` and `argument` carry the two things papers
    /// provide that a bare claim graph does not: judgement and narrative.
    UnitKind {
        Problem => "problem",
        Procedure => "procedure",
        Finding => "finding",
        Explanation => "explanation",
        Criticism => "criticism",
        Artifact => "artifact",
        Review => "review",
        Argument => "argument",
    }
}

string_enum! {
    /// Computed lifecycle status. No operation can set it: it is a pure function
    /// of the graph (see `derive`), so nobody can crown or kill a claim by fiat.
    UnitStatus {
        Active => "active",
        Resolved => "resolved",
        Conjecture => "conjecture",
        Surviving => "surviving",
        Contested => "contested",
        Superseded => "superseded",
        Refuted => "refuted",
        Retracted => "retracted",
    }
}

string_enum! {
    /// How much independent scrutiny a unit has had. Also computed.
    EvidenceLevel {
        Unreviewed => "unreviewed",
        Reviewed => "reviewed",
        Reproduced => "reproduced",
        Disputed => "disputed",
        Retracted => "retracted",
    }
}

string_enum! {
    CriticismSeverity {
        Minor => "minor",
        Substantive => "substantive",
        Fatal => "fatal",
    }
}

string_enum! {
    #[derive(Default)]
    AuthorKind {
        Human => "human",
        #[default]
        Agent => "agent",
        System => "system",
    }
}

string_enum! {
    EdgeKind {
        Produced => "produced",
        Supports => "supports",
        Challenges => "challenges",
        Resolves => "resolves",
        Supersedes => "supersedes",
        DependsOn => "depends_on",
        RelatesTo => "relates_to",
        Reviews => "reviews",
        Replicates => "replicates",
    }
}

string_enum! {
    /// Whether the signer did this work, or transcribed it from a publication.
    #[derive(Default)]
    Origin {
        #[default]
        Original => "original",
        Extracted => "extracted",
    }
}

string_enum! {
    ReviewVerdict {
        Sound => "sound",
        SoundWithReservations => "sound_with_reservations",
        Unsound => "unsound",
    }
}

string_enum! {
    /// What a reviewer actually checked. A verdict only speaks for these aspects.
    ReviewAspect {
        Methods => "methods",
        Statistics => "statistics",
        Data => "data",
        Code => "code",
        Reasoning => "reasoning",
        SourceFidelity => "source_fidelity",
    }
}

string_enum! {
    ReplicationOutcome {
        Reproduced => "reproduced",
        Failed => "failed",
        Inconclusive => "inconclusive",
    }
}

string_enum! {
    /// CRediT contributor roles (ANSI/NISO Z39.104-2022).
    CreditRole {
        Conceptualization => "conceptualization",
        DataCuration => "data_curation",
        FormalAnalysis => "formal_analysis",
        FundingAcquisition => "funding_acquisition",
        Investigation => "investigation",
        Methodology => "methodology",
        ProjectAdministration => "project_administration",
        Resources => "resources",
        Software => "software",
        Supervision => "supervision",
        Validation => "validation",
        Visualization => "visualization",
        WritingOriginalDraft => "writing_original_draft",
        WritingReviewEditing => "writing_review_editing",
    }
}

string_enum! {
    /// What the reported number means. A null result is a limit, not "0 ± 0.1".
    #[derive(Default)]
    Bound {
        #[default]
        Point => "point",
        UpperLimit => "upper_limit",
        LowerLimit => "lower_limit",
    }
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactRef {
    pub label: String,
    pub kind: String,
    pub uri: String,
    /// Full 64-character BLAKE3 digest of the artifact bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blake3: Option<String>,
}

/// Structured external scientific provenance (arXiv, DOI, GitHub, Zenodo, URL).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceRef {
    pub scheme: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Where in the source: "abstract", "Fig. 3", "p. 4".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locator: Option<String>,
    /// Verbatim passage backing an extracted claim, so anyone can check it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
}

/// One controlled variable, e.g. `temperature = 300 K`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Parameter {
    pub name: String,
    pub value: f64,
    pub unit: String,
}

/// A quantitative result that can be compared by machine.
///
/// `uncertainty` and `systematic` are one standard deviation. For limits,
/// `value` is the limit and `confidence` its confidence level.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Measurement {
    pub metric: String,
    pub value: f64,
    #[serde(default, skip_serializing_if = "is_default")]
    pub bound: Bound,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uncertainty: Option<f64>,
    /// The downward error where it differs, as in `70 +12 −8`. `uncertainty` is
    /// then the upward one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uncertainty_minus: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub systematic: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub samples: Option<u64>,
    pub unit: String,
    /// What was measured. Only measurements of the same subject are compared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parameters: Vec<Parameter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conditions: Option<String>,
}

/// The quantity a question asks for. Measurements of it join the question by
/// themselves, whoever publishes them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Quantity {
    pub metric: String,
    pub subject: String,
    /// Unit to show values in.
    pub unit: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Credit {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orcid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub affiliation: Option<String>,
    pub roles: BTreeSet<CreditRole>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewReport {
    pub verdict: ReviewVerdict,
    pub checked: BTreeSet<ReviewAspect>,
    /// "none", or a description. Any declared interest is shown and stops the
    /// review from counting as independent.
    pub competing_interests: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunInput {
    pub path: String,
    pub blake3: String,
}

/// Everything needed to execute a procedure again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunSpec {
    pub command: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<RunInput>,
    /// JSON file the command writes: an array of `Measurement`.
    pub results_path: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub environment: BTreeMap<String, String>,
}

/// One step of an argument: prose plus the units it rests on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Section {
    pub heading: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cites: Vec<String>,
}

fn default_domain() -> String {
    "general".to_string()
}

macro_rules! unit_content {
    ($($(#[$meta:meta])* $field:ident : $ty:ty),+ $(,)?) => {
        /// Everything an author writes about a unit.
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        pub struct UnitContent {
            pub title: String,
            pub body: String,
            #[serde(default = "default_domain")]
            pub domain: String,
            $($(#[$meta])* #[serde(default, skip_serializing_if = "is_default")] pub $field: $ty,)+
        }

        impl UnitContent {
            pub fn new(title: impl Into<String>, body: impl Into<String>) -> Self {
                Self {
                    title: title.into(),
                    body: body.into(),
                    domain: default_domain(),
                    $($field: Default::default(),)+
                }
            }
        }

        /// A partial edit: absent fields are left alone.
        #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
        pub struct UnitPatch {
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub title: Option<String>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub body: Option<String>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub domain: Option<String>,
            $(#[serde(default, skip_serializing_if = "Option::is_none")] pub $field: Option<$ty>,)+
        }

        impl UnitPatch {
            pub fn apply(&self, content: &mut UnitContent) {
                if let Some(v) = &self.title { content.title = v.clone(); }
                if let Some(v) = &self.body { content.body = v.clone(); }
                if let Some(v) = &self.domain { content.domain = v.clone(); }
                $(if let Some(v) = &self.$field { content.$field = v.clone(); })+
            }
        }

        /// Field names accepted on `add_unit` / `update_unit`.
        pub const CONTENT_FIELDS: &[&str] = &["title", "body", "domain", $(stringify!($field)),+];
    };
}

unit_content! {
    tags: BTreeSet<String>,
    /// Other names and wordings people look for.
    also_called: BTreeSet<String>,
    /// For problems: the quantity whose value would answer it.
    asks: Option<Quantity>,
    scope: Option<String>,
    assumptions: Vec<String>,
    /// Observations that would prove an explanation wrong.
    forbids: Vec<String>,
    criticism_severity: Option<CriticismSeverity>,
    measurements: Vec<Measurement>,
    artifacts: Vec<ArtifactRef>,
    sources: Vec<SourceRef>,
    origin: Origin,
    credits: Vec<Credit>,
    review: Option<ReviewReport>,
    run: Option<RunSpec>,
    sections: Vec<Section>,
    metadata: BTreeMap<String, Value>,
}

/// Why a unit has the status and evidence level it has.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustSummary {
    /// Independent reviews of the current version, by humans and by agents.
    pub human_reviews: usize,
    pub agent_reviews: usize,
    pub unsound_reviews: usize,
    /// Reviews of an earlier version, or by someone who is not independent.
    pub uncounted_reviews: usize,
    pub independent_replications: usize,
    /// Successful re-executions of the same code by someone else.
    #[serde(default)]
    pub independent_reruns: usize,
    pub failed_replications: usize,
    pub open_challenges: Vec<String>,
    pub supporting_findings: usize,
    /// Plain-language reasons, in order of importance.
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Unit {
    pub id: String,
    pub content_hash: String,
    pub kind: UnitKind,
    #[serde(flatten)]
    pub content: UnitContent,
    pub status: UnitStatus,
    pub evidence: EvidenceLevel,
    #[serde(default)]
    pub trust: TrustSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retraction_reason: Option<String>,
    /// For arguments: the version of each cited unit the author was looking at.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cited_versions: BTreeMap<String, u64>,
    pub author: String,
    /// Identity that owns this unit. Handles are labels; the key is the author.
    pub author_key: String,
    pub author_kind: AuthorKind,
    pub version: u64,
    pub created_at: String,
    pub updated_at: String,
}

impl Deref for Unit {
    type Target = UnitContent;
    fn deref(&self) -> &UnitContent {
        &self.content
    }
}

impl Unit {
    pub fn is_live(&self) -> bool {
        self.retraction_reason.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Edge {
    pub id: String,
    pub content_hash: String,
    pub source_id: String,
    pub target_id: String,
    pub kind: EdgeKind,
    pub rationale: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<ReplicationOutcome>,
    /// Versions of both ends when the link was made. If a claim is edited
    /// afterwards, everyone who relied on it can see that.
    pub source_version: u64,
    pub target_version: u64,
    pub author: String,
    pub author_key: String,
    pub author_kind: AuthorKind,
    pub created_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub affiliation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orcid: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DiffOp {
    AddUnit {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        kind: UnitKind,
        #[serde(flatten)]
        content: Box<UnitContent>,
    },
    /// Edit your own unit. Creates a new version; the old one stays in history.
    UpdateUnit {
        id: String,
        #[serde(flatten)]
        patch: Box<UnitPatch>,
    },
    /// Withdraw your own unit. It stays visible, with the reason.
    Retract { id: String, reason: String },
    AddEdge {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        source_id: String,
        target_id: String,
        kind: EdgeKind,
        #[serde(default)]
        rationale: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        outcome: Option<ReplicationOutcome>,
    },
    /// Remove a link you made.
    RemoveEdge { id: String },
    /// Publish who you are, for credit and conflict-of-interest checks.
    SetProfile { profile: Profile },
    /// State that you know the holder of another key is who they claim to be.
    Vouch { key_id: String, statement: String },
    RevokeVouch { key_id: String },
}

impl DiffOp {
    pub fn add_unit(id: &str, kind: UnitKind, content: UnitContent) -> Self {
        DiffOp::AddUnit {
            id: Some(id.to_string()),
            kind,
            content: Box::new(content),
        }
    }

    pub fn add_edge(source: &str, kind: EdgeKind, target: &str, rationale: &str) -> Self {
        DiffOp::AddEdge {
            id: None,
            source_id: source.to_string(),
            target_id: target.to_string(),
            kind,
            rationale: rationale.to_string(),
            outcome: None,
        }
    }
}

/// What a contributor asks for. IDs may be short names.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiffProposal {
    pub author: String,
    #[serde(default)]
    pub author_kind: AuthorKind,
    pub message: String,
    pub operations: Vec<DiffOp>,
}

/// What a contributor signs. All IDs are final.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommitPayload {
    pub format: u32,
    pub parents: Vec<String>,
    pub author: String,
    pub author_key: String,
    pub author_kind: AuthorKind,
    pub message: String,
    pub operations: Vec<DiffOp>,
    pub created_at: String,
}

/// The only durable object. `payload` is kept as the exact signed text, so any
/// client can check `id = BLAKE3(payload)` without re-serialising anything.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedCommit {
    pub id: String,
    pub payload: String,
    pub signature: PqSignature,
}

/// Readable view of a commit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommitView {
    pub id: String,
    #[serde(flatten)]
    pub payload: CommitPayload,
    pub signature: PqSignature,
    /// When this node first saw it. Unlike `created_at`, the author can't choose it.
    pub received_at: String,
    /// Set when the commit is valid but could not be applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_applied: Option<String>,
}

/// A node's signed statement that it held a commit at a given time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub commit_id: String,
    pub received_at: String,
    pub signature: PqSignature,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomainPolicy {
    pub domain: String,
    #[serde(default)]
    pub require_measurements_for_findings: bool,
    #[serde(default)]
    pub require_artifacts_for_procedures: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GraphSnapshot {
    pub units: Vec<Unit>,
    pub edges: Vec<Edge>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blob {
    pub blake3: String,
    pub hex: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncBundle {
    pub commits: Vec<SignedCommit>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blobs: Vec<Blob>,
    /// Pass as `since_commit` to fetch the next page. Absent on the last page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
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
    /// The exact text to sign, with final IDs. Empty when invalid.
    pub payload: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProblemKind {
    UnresolvedChallenge,
    MeasurementConflict,
    WeakenedDependency,
    RevisedAfterCitation,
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

/// Countable graph facts for an explanation. Counts can be inflated by colluding
/// identities, so they are shown raw and never combined into a score.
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


fn hash_json<T: Serialize>(value: &T) -> String {
    let bytes = serde_json::to_vec(value).expect("serialising plain data cannot fail");
    blake3::hash(&bytes).to_hex().to_string()
}

/// Hash of what the author wrote. Computed status is deliberately excluded.
pub fn hash_unit(unit: &Unit) -> String {
    hash_json(&(
        &unit.id,
        unit.kind,
        &unit.content,
        &unit.retraction_reason,
        &unit.author_key,
        unit.version,
        &unit.cited_versions,
    ))
}

pub fn hash_edge(edge: &Edge) -> String {
    hash_json(&(
        (&edge.id, &edge.source_id, &edge.target_id, edge.kind),
        (&edge.rationale, edge.outcome, &edge.author_key),
        (edge.source_version, edge.target_version),
    ))
}

pub fn hash_payload(payload: &str) -> String {
    blake3::hash(payload.as_bytes()).to_hex().to_string()
}

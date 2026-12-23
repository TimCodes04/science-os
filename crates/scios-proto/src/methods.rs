use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use scios_core::{
    parse_payload, parse_proposal, AuthorKind, Blob, RuleViolation, SignedCommit, SyncBundle, ValidationResult,
};
use scios_store::{unhex, QueryFilter, Registration, ScienceStore, StoreError};

/// Who is asking. Only local callers may use keys stored on this machine; the
/// network has to bring commits that are already signed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Caller {
    /// A tool run by the owner of this machine.
    Local,
    /// An agent connected over MCP. Always signs as an agent.
    LocalAgent,
    Remote { registration_open: bool },
    /// Remote, holding the operator key.
    Operator,
}

impl Caller {
    pub fn is_local(self) -> bool {
        matches!(self, Caller::Local | Caller::LocalAgent)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl RpcError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
    fn not_found(what: &str) -> Self {
        Self::new(-32004, format!("\"{what}\" not found"))
    }
    fn denied(message: &str) -> Self {
        Self::new(-32001, message)
    }
}

impl From<StoreError> for RpcError {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::Invalid(message) => Self::new(-32602, message),
            other => Self::new(-32000, other.to_string()),
        }
    }
}

type Result<T> = std::result::Result<T, RpcError>;

fn parse<T: DeserializeOwned>(params: Value) -> Result<T> {
    let params = if params.is_null() { json!({}) } else { params };
    serde_json::from_value(params).map_err(|e| RpcError::new(-32602, format!("invalid parameters: {e}")))
}

fn reply(value: impl Serialize) -> Result<Value> {
    serde_json::to_value(value).map_err(|e| RpcError::new(-32000, e.to_string()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Id {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Limit {
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    limit: Option<usize>,
    offset: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchParams {
    text: String,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceParams {
    id: String,
    hops: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BriefParams {
    query: Option<String>,
    unit_id: Option<String>,
    hops: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DomainParams {
    domain: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QueueParams {
    reviewer_key: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ArgumentParams {
    id: String,
    format: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PrepareParams {
    key_id: String,
    proposal: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SubmitParams {
    commit: SignedCommit,
    #[serde(default)]
    blobs: Vec<Blob>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportParams {
    since_commit: Option<String>,
    limit: Option<usize>,
}

fn rejected(errors: Vec<RuleViolation>) -> ValidationResult {
    ValidationResult { valid: false, errors, warnings: Vec::new(), payload: String::new() }
}

/// Whether a method changes the node or is costly enough to rate-limit.
pub fn is_costly(method: &str) -> bool {
    matches!(
        method,
        "commit_diff" | "submit_diff" | "submit_commit" | "prepare_commit" | "import_bundle" | "register_member"
            | "verify_integrity" | "get_receipt"
    )
}

pub fn dispatch(store: &mut ScienceStore, caller: Caller, method: &str, params: Value) -> Result<Value> {
    match method {
        "health" => {
            let mut status = store.status()?;
            if !caller.is_local() {
                // Where the files live is nobody else's business.
                status.root.clear();
            }
            reply(status)
        }
        "query_graph" => reply(store.query(&parse::<QueryFilter>(params)?)?),
        "search" => {
            let p: SearchParams = parse(params)?;
            reply(store.search(&p.text, p.limit.unwrap_or(10).clamp(1, 50))?)
        }
        "suggest" => {
            let p: SearchParams = parse(params)?;
            reply(store.suggest(&p.text, p.limit.unwrap_or(8).clamp(1, 20))?)
        }
        "get_question" => {
            let p: Id = parse(params)?;
            reply(store.question(&p.id)?.ok_or_else(|| RpcError::not_found(&p.id))?)
        }
        "list_questions" => {
            let p: Page = parse(params)?;
            reply(store.list_questions(p.limit.unwrap_or(30), p.offset.unwrap_or(0))?)
        }
        "get_unit" => {
            let p: Id = parse(params)?;
            reply(store.get_unit_detail(&p.id)?.ok_or_else(|| RpcError::not_found(&p.id))?)
        }
        "get_history" => reply(store.history(&parse::<Id>(params)?.id)?),
        "get_argument" => {
            let p: ArgumentParams = parse(params)?;
            let view = store.argument(&p.id)?.ok_or_else(|| RpcError::not_found(&p.id))?;
            match p.format.as_deref() {
                None | Some("json") => reply(view),
                Some("markdown") => reply(view.to_markdown()),
                Some("latex") => reply(view.to_latex()),
                Some("zenodo") => reply(view.to_zenodo()),
                Some(other) => Err(RpcError::new(-32602, format!("unknown format \"{other}\""))),
            }
        }
        "get_citation" => {
            let p: Id = parse(params)?;
            reply(store.bibtex(&p.id)?.ok_or_else(|| RpcError::not_found(&p.id))?)
        }
        "get_domain_dossier" => {
            reply(store.dossier(parse::<DomainParams>(params)?.domain.as_deref().unwrap_or("all"))?)
        }
        "get_brief" => {
            let p: BriefParams = parse(params)?;
            reply(store.brief(p.query.as_deref(), p.unit_id.as_deref(), p.hops.unwrap_or(1))?)
        }
        "get_frontier" => reply(store.frontier(parse::<Limit>(params)?.limit.unwrap_or(12))?),
        "lookup_source" => {
            let p: SourceParams = parse(params)?;
            reply(store.lookup_source(&p.id, p.hops.unwrap_or(1))?)
        }
        "review_queue" => {
            let p: QueueParams = parse(params)?;
            reply(store.review_queue(p.reviewer_key.as_deref(), p.limit.unwrap_or(25))?)
        }
        "list_contributors" => reply(store.list_contributors()?),
        "get_contributor" => {
            let p: Id = parse(params)?;
            reply(store.contributor(&p.id)?.ok_or_else(|| RpcError::not_found(&p.id))?)
        }
        "find_problems" => {
            let limit = parse::<Limit>(params)?.limit.unwrap_or(100);
            let mut problems = store.problem_situations()?;
            let count = problems.len();
            problems.truncate(limit);
            Ok(json!({ "count": count, "problems": problems }))
        }
        "find_conflicts" => {
            let conflicts = store.conflicts()?;
            Ok(json!({ "count": conflicts.len(), "conflicts": conflicts }))
        }
        "explanatory_stats" => {
            let stats = store.explanatory_stats()?;
            Ok(json!({ "count": stats.len(), "stats": stats }))
        }
        "list_rules" => reply(store.list_rules()),
        "list_commits" => reply(store.list_commits(parse::<Limit>(params)?.limit.unwrap_or(25))?),
        "get_commit" => {
            let p: Id = parse(params)?;
            reply(store.get_commit(&p.id)?.ok_or_else(|| RpcError::not_found(&p.id))?)
        }
        "get_signed_commit" => {
            let p: Id = parse(params)?;
            reply(store.get_signed_commit(&p.id)?.ok_or_else(|| RpcError::not_found(&p.id))?)
        }
        "get_receipt" => reply(store.receipt(&parse::<Id>(params)?.id)?),
        "verify_integrity" => reply(store.verify_integrity()?),
        "export_bundle" => {
            let p: ExportParams = parse(params)?;
            reply(store.export_bundle(p.since_commit.as_deref(), p.limit.unwrap_or(200))?)
        }

        "prepare_commit" => {
            let p: PrepareParams = parse(params)?;
            match parse_proposal(p.proposal) {
                Ok(proposal) => reply(store.prepare_commit(&proposal, &p.key_id)?),
                Err(errors) => reply(rejected(errors)),
            }
        }
        "submit_commit" => {
            let p: SubmitParams = parse(params)?;
            if !caller.is_local() {
                check_member(store, &p.commit)?;
            }
            let mut files = Vec::new();
            for blob in &p.blobs {
                let bytes = unhex(&blob.hex).ok_or_else(|| RpcError::new(-32602, "a file isn't valid hex"))?;
                // Only files the signed commit names, so nobody can use the
                // node as free storage.
                if !p.commit.payload.contains(&blob.blake3) || scios_core::hash_bytes(&bytes) != blob.blake3 {
                    return Err(RpcError::new(-32602, "a file doesn't match any digest in the commit"));
                }
                files.push(bytes);
            }
            let outcome = store.submit_commit(&p.commit)?;
            if outcome.ok {
                for bytes in files {
                    store.put_blob(&bytes)?;
                }
            }
            reply(outcome)
        }
        "register_member" => {
            if caller == (Caller::Remote { registration_open: false }) {
                return Err(RpcError::denied("registration is closed on this node. Ask its operator to add your key."));
            }
            reply(store.register_member(&parse::<Registration>(params)?)?)
        }
        "import_bundle" => {
            if matches!(caller, Caller::Remote { .. }) {
                return Err(RpcError::denied("importing needs the operator key."));
            }
            reply(store.import_bundle(&parse::<SyncBundle>(params)?)?)
        }

        "validate_diff" | "commit_diff" | "submit_diff" => {
            let commit = method != "validate_diff";
            if commit && !caller.is_local() {
                return Err(RpcError::denied(
                    "this node doesn't sign for anyone. Use prepare_commit, sign the payload with your own key, then submit_commit.",
                ));
            }
            let mut proposal = match parse_proposal(params) {
                Ok(p) => p,
                Err(errors) if commit => return Ok(json!({ "ok": false, "validation": rejected(errors) })),
                Err(errors) => return reply(rejected(errors)),
            };
            if caller == Caller::LocalAgent {
                proposal.author_kind = AuthorKind::Agent;
            }
            if commit {
                return reply(store.commit_diff(&proposal)?);
            }
            let key = match store.local_identity(&proposal.author)? {
                Some(identity) if caller.is_local() => identity.keypair.key_id,
                _ => "0".repeat(32),
            };
            let mut result = store.prepare_commit(&proposal, &key)?;
            result.payload.clear();
            reply(result)
        }
        _ => Err(RpcError::new(-32601, format!("unknown method \"{method}\""))),
    }
}

/// A network commit has to come from a registered key, under its own name.
fn check_member(store: &ScienceStore, commit: &SignedCommit) -> Result<()> {
    let payload = parse_payload(&commit.payload)
        .map_err(|e| RpcError::new(-32602, e.first().map(|v| v.message.clone()).unwrap_or_default()))?;
    let member = store
        .config()
        .members
        .iter()
        .find(|m| m.key_id == payload.author_key)
        .ok_or_else(|| RpcError::denied("this key isn't registered here. Call register_member first."))?;
    if member.handle != payload.author || member.author_kind != payload.author_kind {
        return Err(RpcError::denied(&format!(
            "this key is registered as \"{}\" ({}), not \"{}\" ({})",
            member.handle,
            member.author_kind.as_str(),
            payload.author,
            payload.author_kind.as_str()
        )));
    }
    Ok(())
}

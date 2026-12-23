//! Where a contribution goes: the local repository, or a shared node.

use scios_core::{
    is_blake3_hex, matches_proposal, parse_payload, registration_digest, sign_digest, Blob, DiffProposal, SyncBundle,
    UnitKind, ValidationResult,
};
use scios_store::{hex, sign_payload, CommitOutcome, LocalIdentity, Registration, ScienceStore, SyncImportReport, UnitDetail};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use crate::Res;

pub struct Remote {
    url: String,
    agent: ureq::Agent,
}

/// ureq reads the proxy variables but not NO_PROXY.
fn bypasses_proxy(url: &str) -> bool {
    let authority = url.split("://").nth(1).unwrap_or("").split('/').next().unwrap_or("");
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => authority.split(':').next().unwrap_or(""),
    };
    let list = std::env::var("NO_PROXY").or_else(|_| std::env::var("no_proxy")).unwrap_or_default();
    matches!(host, "localhost" | "127.0.0.1" | "::1")
        || list.split(',').map(|p| p.trim().trim_start_matches("*.").trim_start_matches('.')).any(|p| {
            p == "*" || (!p.is_empty() && (host == p || host.ends_with(&format!(".{p}"))))
        })
}

impl Remote {
    pub fn new(url: &str) -> Res<Self> {
        if !url.starts_with("http://") && !url.starts_with("https://") {
            return Err(format!("\"{url}\" is not an http(s) address").into());
        }
        let agent = ureq::AgentBuilder::new()
            .timeout(std::time::Duration::from_secs(120))
            .try_proxy_from_env(!bypasses_proxy(url))
            .build();
        Ok(Self { url: url.trim_end_matches('/').to_string(), agent })
    }

    fn post(&self, path: &str, key: Option<&str>, body: &Value) -> Res<Value> {
        let mut request = self.agent.post(&format!("{}{path}", self.url));
        if let Some(key) = key {
            request = request.set("Authorization", &format!("Bearer {key}"));
        }
        match request.send_json(body) {
            Ok(response) => Ok(serde_json::from_reader(response.into_reader())?),
            Err(ureq::Error::Status(code, response)) => {
                let body: Value = response.into_json().unwrap_or_default();
                Err(format!("{} answered {code}: {}", self.url, body["error"].as_str().unwrap_or("no reason given")).into())
            }
            Err(e) => Err(e.into()),
        }
    }

    pub fn rpc<T: DeserializeOwned>(&self, method: &str, params: Value) -> Res<T> {
        let mut reply = self.post("/rpc", None, &json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }))?;
        if let Some(message) = reply["error"]["message"].as_str() {
            return Err(format!("{}: {message}", self.url).into());
        }
        Ok(serde_json::from_value(reply["result"].take())?)
    }

    pub fn blob(&self, hash: &str) -> Res<Vec<u8>> {
        if !is_blake3_hex(hash) {
            return Err("not a BLAKE3 digest".into());
        }
        let mut bytes = Vec::new();
        let reader = self.agent.get(&format!("{}/blob/{hash}", self.url)).call()?.into_reader();
        std::io::Read::read_to_end(&mut std::io::Read::take(reader, scios_store::MAX_BLOB_BYTES as u64 + 1), &mut bytes)?;
        if scios_core::hash_bytes(&bytes) != hash {
            return Err(format!("{} sent the wrong content for {hash}", self.url).into());
        }
        Ok(bytes)
    }

    pub fn join(&self, identity: &LocalIdentity) -> Res<Value> {
        let digest = registration_digest(&identity.handle, &identity.keypair.key_id);
        let registration = Registration {
            handle: identity.handle.clone(),
            author_kind: identity.author_kind,
            signature: sign_digest(&digest, &identity.keypair)?,
        };
        self.rpc("register_member", serde_json::to_value(registration)?)
    }

    /// Fetch everything this repository doesn't have yet.
    pub fn pull(&self, store: &mut ScienceStore) -> Res<SyncImportReport> {
        let mut total = SyncImportReport {
            ok: true,
            imported_commits: 0,
            skipped_commits: 0,
            imported_blobs: 0,
            not_applied: Vec::new(),
            heads: store.heads()?,
        };
        let mut since: Option<String> = None;
        loop {
            let page: SyncBundle =
                serde_json::from_value(self.post("/sync/pull", None, &json!({ "since_commit": since, "limit": 200 }))?)?;
            let report = store.import_bundle(&page)?;
            total.imported_commits += report.imported_commits;
            total.skipped_commits += report.skipped_commits;
            total.imported_blobs += report.imported_blobs;
            total.not_applied.extend(report.not_applied);
            total.heads = report.heads;
            if page.next.is_none() || page.next == since {
                return Ok(total);
            }
            since = page.next;
        }
    }

    pub fn push(&self, store: &ScienceStore, operator_key: &str) -> Res<usize> {
        let mut since: Option<String> = None;
        let mut imported = 0;
        loop {
            let page = store.export_bundle(since.as_deref(), 200)?;
            let report = self.post("/sync/push", Some(operator_key), &serde_json::to_value(&page)?)?;
            imported += report["imported_commits"].as_u64().unwrap_or(0) as usize;
            since = page.next;
            if since.is_none() {
                return Ok(imported);
            }
        }
    }
}

pub enum Target {
    Local(Box<ScienceStore>),
    /// The local store still supplies the signing key.
    Remote(Box<ScienceStore>, Remote),
}

impl Target {
    pub fn store(&self) -> &ScienceStore {
        match self {
            Target::Local(s) | Target::Remote(s, _) => s,
        }
    }

    pub fn unit(&self, id: &str) -> Res<UnitDetail> {
        match self {
            Target::Local(s) => s.get_unit_detail(id)?.ok_or_else(|| format!("\"{id}\" not found").into()),
            Target::Remote(_, r) => r.rpc("get_unit", json!({ "id": id })),
        }
    }

    pub fn blob(&self, hash: &str) -> Res<Vec<u8>> {
        match self {
            Target::Local(s) => s.get_blob(hash)?.ok_or_else(|| format!("file {hash} is not stored here").into()),
            Target::Remote(_, r) => r.blob(hash),
        }
    }

    pub fn publish(&mut self, proposal: &DiffProposal, files: &[Vec<u8>]) -> Res<CommitOutcome> {
        match self {
            Target::Local(store) => {
                for file in files {
                    store.put_blob(file)?;
                }
                Ok(store.commit_diff(proposal)?)
            }
            Target::Remote(store, remote) => {
                let identity = store.ensure_identity(&proposal.author, proposal.author_kind)?;
                let key_id = &identity.keypair.key_id;
                let validation: ValidationResult =
                    remote.rpc("prepare_commit", json!({ "key_id": key_id, "proposal": proposal }))?;
                if !validation.valid {
                    return Ok(CommitOutcome { ok: false, commit: None, validation });
                }
                let payload = parse_payload(&validation.payload).map_err(|e| format!("{e:?}"))?;
                if !matches_proposal(&payload, proposal, key_id) {
                    return Err("the server changed the proposal before signing, so it was not signed".into());
                }
                let commit = sign_payload(&validation.payload, &identity.keypair)?;
                let blobs: Vec<Blob> =
                    files.iter().map(|f| Blob { blake3: scios_core::hash_bytes(f), hex: hex(f) }).collect();
                let mut outcome: CommitOutcome = remote.rpc("submit_commit", json!({ "commit": commit, "blobs": blobs }))?;
                outcome.validation.warnings = validation.warnings;
                Ok(outcome)
            }
        }
    }
}

/// The runnable procedure behind a finding, if there is one.
pub fn producing_run(detail: &UnitDetail) -> Option<&scios_core::Unit> {
    detail
        .incoming
        .iter()
        .find(|l| {
            l.edge.kind == scios_core::EdgeKind::Produced
                && l.unit.kind == UnitKind::Procedure
                && l.unit.run.is_some()
        })
        .map(|l| &l.unit)
}

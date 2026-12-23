//! Storage for a science-os node.
//!
//! `.scios/commits` holds signed commits and `.scios/blobs` holds files, both
//! named by their BLAKE3 hash. Those two directories are the record. The SQLite
//! index next to them is a cache that `rebuild` can recreate.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use scios_core::{
    apply, format_time, generate_keypair, hash_payload, is_blake3_hex, lint, parse_payload, prepare,
    receipt_digest, references, registration_digest, sign_digest, verify_digest_signature, AuthorKind, Blob,
    CommitPayload, CommitView, DiffProposal, DomainPolicy, Edge, PqKeypair, PqSignature, Receipt,
    RuleSeverity, RuleViolation, SignedCommit, SyncBundle, ValidationResult, FORMAT_VERSION,
};

mod index;
mod search;
mod views;

pub use index::normalize_source;
pub use search::*;
pub use views::*;

/// Largest file accepted as a blob. Larger data belongs in a data repository,
/// linked by URL and digest.
pub const MAX_BLOB_BYTES: usize = 32 * 1024 * 1024;
const MAX_CLOCK_SKEW: chrono::Duration = chrono::Duration::minutes(10);
const NODE_KEY: &str = "node";

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("no science-os repository at {0}. Run `scios init` first")]
    NotInitialized(PathBuf),
    #[error("a science-os repository already exists at {0}")]
    AlreadyInitialized(PathBuf),
    #[error("{0} was written by an older version of science-os, which didn't sign every commit. Move its .scios folder away and run `scios init`")]
    OldFormat(PathBuf),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("serialisation error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("cryptography error: {0}")]
    Crypto(String),
    #[error("damaged repository: {0}")]
    Corrupted(String),
    #[error("{0}")]
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, StoreError>;

fn invalid<T>(message: impl Into<String>) -> Result<T> {
    Err(StoreError::Invalid(message.into()))
}

fn default_hops() -> usize {
    2
}

/// Choices local to this node. They are never synced: each lab decides for
/// itself whom it trusts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeConfig {
    pub format: u32,
    /// Keys this node trusts directly. Empty means every key counts.
    #[serde(default)]
    pub trust_roots: Vec<String>,
    /// How many vouching steps from a root still count.
    #[serde(default = "default_hops")]
    pub vouch_hops: usize,
    /// Who may submit commits over the network.
    #[serde(default)]
    pub members: Vec<Member>,
    #[serde(default)]
    pub policies: Vec<DomainPolicy>,
}

impl Default for NodeConfig {
    fn default() -> Self {
        Self {
            format: FORMAT_VERSION,
            trust_roots: Vec::new(),
            vouch_hops: default_hops(),
            members: Vec::new(),
            policies: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub handle: String,
    pub key_id: String,
    pub author_kind: AuthorKind,
    pub registered_at: String,
}

/// Proof that whoever asks for a handle holds the key they present.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Registration {
    pub handle: String,
    #[serde(default)]
    pub author_kind: AuthorKind,
    /// Signature over `registration_digest(handle, key_id)`.
    pub signature: PqSignature,
}

/// A signing key kept on this machine.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalIdentity {
    pub handle: String,
    pub author_kind: AuthorKind,
    pub keypair: PqKeypair,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitOutcome {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<CommitView>,
    pub validation: ValidationResult,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntegrityReport {
    pub ok: bool,
    pub heads: Vec<String>,
    /// Commits whose hash and signature were both checked.
    pub commits_verified: usize,
    pub blobs_verified: usize,
    /// Units and links whose indexed state matches a fresh replay of the log.
    pub replayed: usize,
    /// Commits that are signed but broke a rule, so have no effect.
    pub not_applied: usize,
    pub missing_blobs: Vec<String>,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncImportReport {
    pub ok: bool,
    pub imported_commits: usize,
    pub skipped_commits: usize,
    pub imported_blobs: usize,
    pub not_applied: Vec<String>,
    pub heads: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct StoredCommit {
    received_at: String,
    #[serde(flatten)]
    commit: SignedCommit,
}

pub struct ScienceStore {
    root: PathBuf,
    dir: PathBuf,
    config: NodeConfig,
    conn: Connection,
}

fn now() -> String {
    format_time(Utc::now())
}

/// Write so that a crash leaves either the old file or the new one.
fn write_atomic(path: &Path, bytes: &[u8], private: bool) -> Result<()> {
    let dir = path.parent().expect("repository files have a parent");
    fs::create_dir_all(dir)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    if private {
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    }
    let mut file = options.open(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(&tmp, path)?;
    Ok(())
}

fn hash_dir(base: &Path, hash: &str) -> PathBuf {
    base.join(&hash[..2]).join(hash)
}

fn list_hashed(base: &Path) -> Result<BTreeSet<String>> {
    let mut out = BTreeSet::new();
    if !base.exists() {
        return Ok(out);
    }
    for shard in fs::read_dir(base)? {
        let shard = shard?.path();
        if shard.is_dir() {
            for file in fs::read_dir(shard)? {
                let name = file?.file_name().to_string_lossy().into_owned();
                if is_blake3_hex(&name) {
                    out.insert(name);
                }
            }
        }
    }
    Ok(out)
}

/// Check hash, signature, structure and that the signer is the stated author.
fn check_commit(commit: &SignedCommit) -> Result<CommitPayload> {
    let short = commit.id.chars().take(12).collect::<String>();
    if hash_payload(&commit.payload) != commit.id {
        return invalid(format!("commit {short}: the content doesn't match its hash"));
    }
    if !verify_digest_signature(&commit.id, &commit.signature).unwrap_or(false) {
        return invalid(format!("commit {short}: bad signature"));
    }
    let payload = parse_payload(&commit.payload)
        .map_err(|e| StoreError::Invalid(format!("commit {short}: {}", index::describe(&e))))?;
    if payload.format != FORMAT_VERSION {
        return invalid(format!("commit {short}: unsupported format {}", payload.format));
    }
    if payload.author_key != commit.signature.key_id {
        return invalid(format!("commit {short}: signed by a different key than its author's"));
    }
    let created = chrono::DateTime::parse_from_rfc3339(&payload.created_at)
        .map_err(|e| StoreError::Invalid(e.to_string()))?;
    if created.with_timezone(&Utc) > Utc::now() + MAX_CLOCK_SKEW {
        return invalid(format!("commit {short}: dated in the future ({})", payload.created_at));
    }
    Ok(payload)
}

/// Blobs a commit needs: stored artifacts and run inputs.
fn blob_refs(payload: &CommitPayload) -> BTreeSet<String> {
    use scios_core::DiffOp;
    let mut out = BTreeSet::new();
    let mut add = |artifacts: Option<&Vec<scios_core::ArtifactRef>>, run: Option<&scios_core::RunSpec>| {
        out.extend(artifacts.into_iter().flatten().filter_map(|a| a.uri.strip_prefix("blake3:")).map(str::to_string));
        out.extend(run.into_iter().flat_map(|r| &r.inputs).map(|i| i.blake3.clone()));
    };
    for op in &payload.operations {
        match op {
            DiffOp::AddUnit { content, .. } => add(Some(&content.artifacts), content.run.as_ref()),
            DiffOp::UpdateUnit { patch, .. } => {
                add(patch.artifacts.as_ref(), patch.run.as_ref().and_then(|r| r.as_ref()))
            }
            _ => {}
        }
    }
    out.retain(|h| is_blake3_hex(h));
    out
}

impl ScienceStore {
    pub fn init(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        let dir = root.join(".scios");
        if dir.exists() {
            return Err(StoreError::AlreadyInitialized(root));
        }
        for sub in ["commits", "blobs", "keys"] {
            fs::create_dir_all(dir.join(sub))?;
        }
        write_atomic(&dir.join("config.json"), &serde_json::to_vec_pretty(&NodeConfig::default())?, false)?;
        Self::open(root)
    }

    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        let dir = root.join(".scios");
        if !dir.exists() {
            return Err(StoreError::NotInitialized(root));
        }
        let config_path = dir.join("config.json");
        if !config_path.exists() {
            return Err(StoreError::OldFormat(root));
        }
        let config: NodeConfig = serde_json::from_slice(&fs::read(config_path)?)?;
        if config.format != FORMAT_VERSION {
            return invalid(format!("this repository uses format {}, and this version reads {FORMAT_VERSION}", config.format));
        }
        let index_path = dir.join("index.sqlite");
        let (conn, current) = Self::open_index(&index_path)?;
        let mut store = Self { root, dir, config, conn };
        if !current && !list_hashed(&store.dir.join("commits"))?.is_empty() {
            store.rebuild()?;
        }
        Ok(store)
    }

    /// Also says whether the index was already there in this version.
    fn open_index(path: &Path) -> Result<(Connection, bool)> {
        let mut conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(10))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.set_prepared_statement_cache_capacity(64);
        let version = |c: &Connection| c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0));
        if version(&conn)? == index::INDEX_VERSION {
            return Ok((conn, true));
        }
        // Another process may be doing the same, so look again under the lock.
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let found = version(&tx)?;
        if found > index::INDEX_VERSION {
            return invalid("the index was written by a newer version of science-os. Update this one");
        }
        let current = found == index::INDEX_VERSION;
        if !current {
            // Virtual tables first: dropping them drops the tables behind them.
            for kind in ["sql LIKE 'CREATE VIRTUAL%'", "name NOT LIKE 'sqlite_%'"] {
                for table in index::strings(&tx, &format!("SELECT name FROM sqlite_master WHERE type = 'table' AND {kind}"), [])? {
                    tx.execute(&format!("DROP TABLE IF EXISTS \"{table}\""), [])?;
                }
            }
            tx.execute_batch(index::SCHEMA)?;
            tx.pragma_update(None, "user_version", index::INDEX_VERSION)?;
        }
        tx.commit()?;
        Ok((conn, current))
    }

    pub fn open_or_init(root: impl AsRef<Path>) -> Result<Self> {
        if root.as_ref().join(".scios").exists() {
            Self::open(root)
        } else {
            Self::init(root)
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn scios_dir(&self) -> &Path {
        &self.dir
    }

    pub fn config(&self) -> &NodeConfig {
        &self.config
    }

    /// Change node settings. Status is recomputed because trust may have moved.
    pub fn update_config(&mut self, change: impl FnOnce(&mut NodeConfig)) -> Result<()> {
        // Re-read, so a running daemon and the CLI don't undo each other's edits.
        let mut config: NodeConfig = serde_json::from_slice(&fs::read(self.dir.join("config.json"))?)?;
        change(&mut config);
        write_atomic(&self.dir.join("config.json"), &serde_json::to_vec_pretty(&config)?, false)?;
        let trust_changed =
            config.trust_roots != self.config.trust_roots || config.vouch_hops != self.config.vouch_hops;
        self.config = config;
        if trust_changed {
            let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            index::derive(&tx, &self.config, &index::Touched { everything: true, ..Default::default() })?;
            tx.commit()?;
        }
        Ok(())
    }

    // ── Identities ────────────────────────────────────────────────────────

    fn key_path(&self, handle: &str) -> PathBuf {
        let safe: String = handle.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).take(40).collect();
        // The hash keeps "a.b" and "a_b" apart.
        let hash = blake3::hash(handle.as_bytes()).to_hex();
        self.dir.join("keys").join(format!("{safe}-{}.ml-dsa-65.json", &hash[..8]))
    }

    pub fn local_identity(&self, handle: &str) -> Result<Option<LocalIdentity>> {
        let path = self.key_path(handle);
        if !path.exists() {
            return Ok(None);
        }
        Ok(Some(serde_json::from_slice(&fs::read(path)?)?))
    }

    pub fn local_identities(&self) -> Result<Vec<LocalIdentity>> {
        let mut out: Vec<LocalIdentity> = Vec::new();
        for entry in fs::read_dir(self.dir.join("keys"))? {
            let path = entry?.path();
            if path.to_string_lossy().ends_with(".ml-dsa-65.json") {
                let identity: LocalIdentity = serde_json::from_slice(&fs::read(path)?)?;
                if identity.author_kind != AuthorKind::System {
                    out.push(identity);
                }
            }
        }
        out.sort_by(|a, b| a.handle.cmp(&b.handle));
        Ok(out)
    }

    /// Get or create the key for a handle on this machine.
    pub fn ensure_identity(&self, handle: &str, author_kind: AuthorKind) -> Result<LocalIdentity> {
        if let Some(existing) = self.local_identity(handle)? {
            if existing.author_kind != author_kind {
                return invalid(format!(
                    "\"{handle}\" is a {} identity on this machine, so it can't sign as {}. Use another name.",
                    existing.author_kind.as_str(),
                    author_kind.as_str()
                ));
            }
            return Ok(existing);
        }
        let identity = LocalIdentity {
            handle: handle.to_string(),
            author_kind,
            keypair: generate_keypair().map_err(StoreError::Crypto)?,
        };
        self.save_identity(&identity)?;
        Ok(identity)
    }

    pub fn save_identity(&self, identity: &LocalIdentity) -> Result<()> {
        let probe = sign_digest("probe", &identity.keypair).map_err(StoreError::Crypto)?;
        if !verify_digest_signature("probe", &probe).map_err(StoreError::Crypto)? {
            return invalid("the private and public halves of this key don't match");
        }
        let path = self.key_path(&identity.handle);
        if let Some(existing) = self.local_identity(&identity.handle)? {
            if existing.keypair.key_id != identity.keypair.key_id {
                return invalid(format!("\"{}\" already has a different key here", identity.handle));
            }
        }
        write_atomic(&path, &serde_json::to_vec_pretty(identity)?, true)
    }

    /// Let a key submit commits to this node under a handle.
    pub fn register_member(&mut self, r: &Registration) -> Result<Member> {
        let digest = registration_digest(&r.handle, &r.signature.key_id);
        if !verify_digest_signature(&digest, &r.signature).unwrap_or(false) {
            return invalid("the registration isn't signed by the key it presents");
        }
        if r.handle.is_empty() || r.handle.len() > 100 || r.handle.trim() != r.handle || r.handle.chars().any(char::is_control) {
            return invalid("a handle must be 1–100 characters");
        }
        self.reload_config()?;
        if let Some(m) = self.config.members.iter().find(|m| m.handle.eq_ignore_ascii_case(&r.handle)) {
            return if m.key_id == r.signature.key_id {
                Ok(m.clone())
            } else {
                invalid(format!("the handle \"{}\" is taken on this node", r.handle))
            };
        }
        // Someone may already have published here under this name with another key.
        let taken: Option<String> = self
            .conn
            .query_row(
                "SELECT author_key FROM commits WHERE author = ?1 COLLATE NOCASE AND author_key != ?2 LIMIT 1",
                params![r.handle, r.signature.key_id],
                |row| row.get(0),
            )
            .optional()?;
        if taken.is_some() {
            return invalid(format!("the handle \"{}\" already belongs to another key in this graph", r.handle));
        }
        let member = Member {
            handle: r.handle.clone(),
            key_id: r.signature.key_id.clone(),
            author_kind: r.author_kind,
            registered_at: now(),
        };
        let added = member.clone();
        self.update_config(move |c| c.members.push(added))?;
        Ok(member)
    }

    fn reload_config(&mut self) -> Result<()> {
        self.config = serde_json::from_slice(&fs::read(self.dir.join("config.json"))?)?;
        Ok(())
    }

    // ── Writing ───────────────────────────────────────────────────────────

    /// Turn a proposal into the exact text its author has to sign.
    pub fn prepare_commit(&self, proposal: &DiffProposal, key_id: &str) -> Result<ValidationResult> {
        let (unit_refs, edge_refs) = references(&proposal.operations);
        let units = index::candidates(&self.conn, "units", &unit_refs)?;
        let edges = index::candidates(&self.conn, "edges", &edge_refs)?;
        let heads = index::heads(&self.conn)?;
        let payload = match prepare(proposal, key_id, heads, &now(), &units, &edges) {
            Ok(payload) => payload,
            Err(errors) => return Ok(rejected(errors)),
        };
        let mut result = self.check_payload(&payload)?;
        if result.valid {
            result.payload = serde_json::to_string(&payload)?;
        }
        Ok(result)
    }

    /// Dry-run a payload against the current graph and this node's policies.
    fn check_payload(&self, payload: &CommitPayload) -> Result<ValidationResult> {
        let (units, edges) = index::load_context(&self.conn, &payload.operations)?;
        let changes = match apply(payload, &units, &edges) {
            Ok(changes) => changes,
            Err(errors) => return Ok(rejected(errors)),
        };
        let nearby: Vec<Edge> = index::select_json(
            &self.conn,
            "SELECT data FROM edges WHERE kind = 'produced' AND target_id IN (SELECT value FROM json_each(?1))",
            [index::id_list(changes.units.keys())],
        )?;
        let nearby: BTreeMap<String, Edge> = nearby.into_iter().map(|e| (e.id.clone(), e)).collect();
        let (errors, warnings) = lint(&changes, &nearby, &self.config.policies);
        Ok(ValidationResult { valid: errors.is_empty(), errors, warnings, payload: String::new() })
    }

    /// Accept new signed work. It has to build on the current state, so authors
    /// always see what they are contradicting before they sign.
    pub fn submit_commit(&mut self, commit: &SignedCommit) -> Result<CommitOutcome> {
        let payload = check_commit(commit)?;
        if self.has_commit(&commit.id)? {
            return invalid("this commit has already been submitted");
        }
        let heads: BTreeSet<String> = index::heads(&self.conn)?.into_iter().collect();
        if payload.parents.iter().cloned().collect::<BTreeSet<_>>() != heads {
            return Ok(CommitOutcome { ok: false, commit: None, validation: rejected(vec![stale()]) });
        }
        let validation = self.check_payload(&payload)?;
        if !validation.valid {
            return Ok(CommitOutcome { ok: false, commit: None, validation });
        }
        let report = self.ingest(std::slice::from_ref(commit), Some(&heads))?;
        if report.is_none() {
            // Another process committed between the check and the lock.
            return Ok(CommitOutcome { ok: false, commit: None, validation: rejected(vec![stale()]) });
        }
        Ok(CommitOutcome { ok: true, commit: self.get_commit(&commit.id)?, validation })
    }

    /// Prepare, sign with the author's key on this machine, and submit.
    pub fn commit_diff(&mut self, proposal: &DiffProposal) -> Result<CommitOutcome> {
        let identity = self.ensure_identity(&proposal.author, proposal.author_kind)?;
        for attempt in 0.. {
            let validation = self.prepare_commit(proposal, &identity.keypair.key_id)?;
            if !validation.valid {
                return Ok(CommitOutcome { ok: false, commit: None, validation });
            }
            let commit = sign_payload(&validation.payload, &identity.keypair)?;
            let outcome = self.submit_commit(&commit)?;
            let is_stale = outcome.validation.errors.iter().any(|e| e.rule_id == STALE);
            if !is_stale || attempt >= 5 {
                return Ok(outcome);
            }
        }
        unreachable!("the loop returns")
    }

    /// Add verified commits to the log and update the index in one transaction.
    /// Returns `None` if `expected_heads` no longer holds.
    fn ingest(&mut self, commits: &[SignedCommit], expected_heads: Option<&BTreeSet<String>>) -> Result<Option<Vec<String>>> {
        // Another process may have changed whom this node trusts.
        self.reload_config()?;
        let commits_dir = self.dir.join("commits");
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut heads: BTreeSet<String> = index::heads(&tx)?.into_iter().collect();
        if expected_heads.is_some_and(|expected| *expected != heads) {
            return Ok(None);
        }
        let mut written = Vec::new();
        let result = (|| -> Result<Vec<String>> {
            let received_at = now();
            let mut linear = true;
            for commit in commits {
                let parents = index::parents_of(&commit.payload)?;
                // A commit that has seen every head comes last in any order.
                linear &= heads.is_subset(&parents);
                for p in &parents {
                    heads.remove(p);
                }
                heads.insert(commit.id.clone());
                log_commit(&tx, commit, &received_at)?;
                let path = hash_dir(&commits_dir, &commit.id);
                let stored = StoredCommit { received_at: received_at.clone(), commit: commit.clone() };
                written.push(path.clone());
                write_atomic(&path, &serde_json::to_vec(&stored)?, false)?;
            }
            if linear {
                let mut touched = index::Touched::default();
                for commit in commits {
                    index::replay_commit(&tx, &commit.id, &commit.payload, &mut touched)?;
                }
                index::derive(&tx, &self.config, &touched)?;
            } else {
                index::replay_all(&tx, &self.config)?;
            }
            tx.execute("DELETE FROM heads", [])?;
            for head in &heads {
                tx.execute("INSERT INTO heads (id) VALUES (?1)", [head])?;
            }
            let ids: Vec<&String> = commits.iter().map(|c| &c.id).collect();
            index::strings(
                &tx,
                "SELECT id FROM commits WHERE not_applied IS NOT NULL AND id IN (SELECT value FROM json_each(?1))",
                [index::id_list(ids)],
            )
        })()
        .and_then(|not_applied| {
            tx.commit()?;
            Ok(not_applied)
        });
        if result.is_err() {
            for path in written {
                let _ = fs::remove_file(path);
            }
        }
        result.map(Some)
    }

    // ── Blobs ─────────────────────────────────────────────────────────────

    pub fn put_blob(&self, bytes: &[u8]) -> Result<String> {
        if bytes.len() > MAX_BLOB_BYTES {
            return invalid(format!("files over {} MB can't be stored here. Deposit the file in a data repository and link it.", MAX_BLOB_BYTES / 1024 / 1024));
        }
        let hash = blake3::hash(bytes).to_hex().to_string();
        let path = hash_dir(&self.dir.join("blobs"), &hash);
        if !path.exists() {
            write_atomic(&path, bytes, false)?;
        }
        Ok(hash)
    }

    pub fn get_blob(&self, hash: &str) -> Result<Option<Vec<u8>>> {
        if !is_blake3_hex(hash) {
            return invalid("not a BLAKE3 digest");
        }
        let path = hash_dir(&self.dir.join("blobs"), hash);
        if !path.exists() {
            return Ok(None);
        }
        let bytes = fs::read(path)?;
        if blake3::hash(&bytes).to_hex().as_str() != hash {
            return Err(StoreError::Corrupted(format!("blob {hash} has been altered")));
        }
        Ok(Some(bytes))
    }

    // ── Exchange between nodes ────────────────────────────────────────────

    /// One page of the log, oldest first. Follow `next` until it is absent.
    pub fn export_bundle(&self, since: Option<&str>, limit: usize) -> Result<SyncBundle> {
        let after: i64 = match since {
            None => 0,
            Some(id) => self
                .conn
                .query_row("SELECT seq FROM commits WHERE id = ?1", [id], |r| r.get(0))
                .optional()?
                .ok_or_else(|| StoreError::Invalid(format!("unknown commit {id}")))?,
        };
        let limit = limit.clamp(1, 1000);
        let mut stmt = self
            .conn
            .prepare("SELECT id, payload, signature FROM commits WHERE seq > ?1 ORDER BY seq LIMIT ?2")?;
        let rows = stmt.query_map(params![after, limit as i64 + 1], |r| {
            Ok(SignedCommit { id: r.get(0)?, payload: r.get(1)?, signature: index::json_column(r, 2)? })
        })?;
        let mut bundle = SyncBundle::default();
        let mut blob_bytes = 0;
        let mut included = BTreeSet::new();
        for row in rows {
            // Always make progress, even past one commit with very large files.
            if bundle.commits.len() >= limit || blob_bytes > MAX_BLOB_BYTES {
                bundle.next = bundle.commits.last().map(|c: &SignedCommit| c.id.clone());
                break;
            }
            let commit = row?;
            let payload = parse_payload(&commit.payload).map_err(|e| StoreError::Corrupted(index::describe(&e)))?;
            for hash in blob_refs(&payload) {
                if included.insert(hash.clone()) {
                    if let Some(bytes) = self.get_blob(&hash)? {
                        blob_bytes += bytes.len();
                        bundle.blobs.push(Blob { hex: hex(&bytes), blake3: hash });
                    }
                }
            }
            bundle.commits.push(commit);
        }
        Ok(bundle)
    }

    /// Merge another node's commits. Every one is checked first, and one bad
    /// commit rejects the bundle.
    pub fn import_bundle(&mut self, bundle: &SyncBundle) -> Result<SyncImportReport> {
        let mut new = Vec::new();
        let mut seen = BTreeSet::new();
        for commit in &bundle.commits {
            if self.has_commit(&commit.id)? || seen.contains(&commit.id) {
                continue;
            }
            let payload = check_commit(commit)?;
            for parent in &payload.parents {
                if !seen.contains(parent) && !self.has_commit(parent)? {
                    return invalid(format!("commit {} builds on {parent}, which is not here. Import earlier pages first", commit.id));
                }
            }
            seen.insert(commit.id.clone());
            new.push(commit.clone());
        }
        let mut blobs = Vec::new();
        for blob in &bundle.blobs {
            let bytes = unhex(&blob.hex).ok_or_else(|| StoreError::Invalid("a blob isn't valid hex".into()))?;
            if blake3::hash(&bytes).to_hex().as_str() != blob.blake3 {
                return invalid(format!("blob {} doesn't match its hash", blob.blake3));
            }
            blobs.push(bytes);
        }
        for bytes in &blobs {
            self.put_blob(bytes)?;
        }
        let not_applied = if new.is_empty() { Vec::new() } else { self.ingest(&new, None)?.unwrap_or_default() };
        Ok(SyncImportReport {
            ok: true,
            imported_commits: new.len(),
            skipped_commits: bundle.commits.len() - new.len(),
            imported_blobs: blobs.len(),
            not_applied,
            heads: self.heads()?,
        })
    }

    // ── Integrity ─────────────────────────────────────────────────────────

    /// Recreate the index from the signed commits on disk.
    pub fn rebuild(&mut self) -> Result<usize> {
        let commits_dir = self.dir.join("commits");
        let mut commits = BTreeMap::new();
        for id in list_hashed(&commits_dir)? {
            let stored: StoredCommit = serde_json::from_slice(&fs::read(hash_dir(&commits_dir, &id))?)?;
            check_commit(&stored.commit)?;
            if stored.commit.id != id {
                return Err(StoreError::Corrupted(format!("commit file {id} holds another commit")));
            }
            commits.insert(id, stored);
        }
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM commits", [])?;
        load_log(&tx, commits.values())?;
        index::replay_all(&tx, &self.config)?;
        tx.commit()?;
        Ok(commits.len())
    }

    /// Check every signature and file, then replay the log from nothing and
    /// compare the result with the index people are reading from.
    pub fn verify_integrity(&self) -> Result<IntegrityReport> {
        let mut errors = Vec::new();
        let commits_dir = self.dir.join("commits");
        let on_disk = list_hashed(&commits_dir)?;
        let indexed: BTreeSet<String> = index::strings(&self.conn, "SELECT id FROM commits", [])?.into_iter().collect();
        for id in indexed.difference(&on_disk) {
            errors.push(format!("commit {id} is in the index but its file is missing"));
        }
        for id in on_disk.difference(&indexed) {
            errors.push(format!("commit {id} is on disk but not in the index. Run `scios rebuild`"));
        }
        let mut good = Vec::new();
        let mut blobs = BTreeSet::new();
        for id in &on_disk {
            let checked = fs::read(hash_dir(&commits_dir, id))
                .map_err(StoreError::from)
                .and_then(|bytes| Ok(serde_json::from_slice::<StoredCommit>(&bytes)?))
                .and_then(|stored| {
                    if stored.commit.id != *id {
                        return invalid(format!("commit file {id} holds another commit"));
                    }
                    Ok((check_commit(&stored.commit)?, stored))
                });
            match checked {
                Ok((payload, stored)) => {
                    blobs.extend(blob_refs(&payload));
                    good.push(stored);
                }
                Err(e) => errors.push(e.to_string()),
            }
        }
        let have = list_hashed(&self.dir.join("blobs"))?;
        for hash in &have {
            if let Err(e) = self.get_blob(hash) {
                errors.push(e.to_string());
            }
        }

        let fresh = Connection::open_in_memory()?;
        fresh.execute_batch(index::SCHEMA)?;
        let mut replayed = 0;
        let tx = fresh.unchecked_transaction()?;
        load_log(&tx, good.iter())?;
        match index::replay_all(&tx, &self.config) {
            Err(e) => errors.push(e.to_string()),
            Ok(()) => {
                for (name, sql) in [
                    ("unit", "SELECT id, data FROM units"),
                    ("link", "SELECT id, data FROM edges"),
                    ("profile", "SELECT key_id, data FROM profiles"),
                    ("vouch", "SELECT from_key || ' ' || to_key, statement FROM vouches"),
                    ("commit", "SELECT id, author_key || coalesce(not_applied, '') || payload FROM commits"),
                    ("head", "SELECT id, id FROM heads"),
                ] {
                    let (expected, actual) = (table_map(&tx, sql)?, table_map(&self.conn, sql)?);
                    replayed += if matches!(name, "unit" | "link") { expected.len() } else { 0 };
                    let ids: BTreeSet<&String> = expected.keys().chain(actual.keys()).collect();
                    for id in ids {
                        if expected.get(id) != actual.get(id) {
                            errors.push(format!("{name} {id} in the index doesn't match the signed log. Run `scios rebuild`"));
                        }
                    }
                }
            }
        }
        errors.truncate(100);
        Ok(IntegrityReport {
            ok: errors.is_empty(),
            heads: self.heads()?,
            commits_verified: good.len(),
            blobs_verified: have.len(),
            replayed,
            not_applied: self.count("SELECT count(*) FROM commits WHERE not_applied IS NOT NULL")?,
            missing_blobs: blobs.difference(&have).cloned().collect(),
            errors,
        })
    }

    /// This node's signed statement of when it first held a commit.
    pub fn receipt(&self, commit_id: &str) -> Result<Receipt> {
        let commit_id = &self
            .full_commit_id(commit_id)?
            .ok_or_else(|| StoreError::Invalid(format!("unknown commit {commit_id}")))?;
        let received_at: String = self
            .conn
            .query_row("SELECT received_at FROM commits WHERE id = ?1", [commit_id], |r| r.get(0))?;
        let node = self.ensure_identity(NODE_KEY, AuthorKind::System)?;
        let signature = sign_digest(&receipt_digest(commit_id, &received_at), &node.keypair).map_err(StoreError::Crypto)?;
        Ok(Receipt { commit_id: commit_id.to_string(), received_at, signature })
    }

    fn has_commit(&self, id: &str) -> Result<bool> {
        Ok(self
            .conn
            .prepare_cached("SELECT 1 FROM commits WHERE id = ?1")?
            .exists([id])?)
    }
}

const STALE: &str = "STALE_PARENTS";

fn stale() -> RuleViolation {
    RuleViolation {
        rule_id: STALE.to_string(),
        severity: RuleSeverity::Error,
        message: "the graph changed since this was prepared. Prepare and sign it again.".to_string(),
        target_id: None,
    }
}

fn rejected(errors: Vec<RuleViolation>) -> ValidationResult {
    ValidationResult { valid: false, errors, warnings: Vec::new(), payload: String::new() }
}

pub fn sign_payload(payload: &str, key: &PqKeypair) -> Result<SignedCommit> {
    let id = hash_payload(payload);
    let signature = sign_digest(&id, key).map_err(StoreError::Crypto)?;
    Ok(SignedCommit { id, payload: payload.to_string(), signature })
}

fn log_commit(tx: &Transaction, commit: &SignedCommit, received_at: &str) -> Result<()> {
    let payload = parse_payload(&commit.payload).map_err(|e| StoreError::Invalid(index::describe(&e)))?;
    tx.prepare_cached(
        "INSERT INTO commits (id, payload, signature, author, author_key, author_kind, created_at, received_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?
    .execute(params![
        commit.id,
        commit.payload,
        serde_json::to_string(&commit.signature)?,
        payload.author,
        payload.author_key,
        payload.author_kind.as_str(),
        payload.created_at,
        received_at,
    ])?;
    Ok(())
}

/// Load a whole log, parents before children, and set the heads.
fn load_log<'a>(tx: &Transaction, commits: impl Iterator<Item = &'a StoredCommit>) -> Result<()> {
    let mut commits: Vec<&StoredCommit> = commits.collect();
    // Export pages follow `seq`, which must keep parents first. Receipt order
    // does, except within one bundle, so finish with a topological pass.
    commits.sort_by(|a, b| a.received_at.cmp(&b.received_at).then(a.commit.id.cmp(&b.commit.id)));
    let ids: BTreeSet<&String> = commits.iter().map(|c| &c.commit.id).collect();
    let mut done: BTreeSet<&String> = BTreeSet::new();
    let mut heads: BTreeSet<&String> = ids.clone();
    let mut blocked: BTreeMap<String, Vec<(&StoredCommit, BTreeSet<String>)>> = BTreeMap::new();
    let mut stack: Vec<(&StoredCommit, BTreeSet<String>)> = Vec::new();
    for commit in commits {
        let parents = index::parents_of(&commit.commit.payload)?;
        for p in &parents {
            heads.remove(p);
        }
        stack.push((commit, parents));
        while let Some((next, mut parents)) = stack.pop() {
            parents.retain(|p| ids.contains(p) && !done.contains(p));
            if let Some(p) = parents.first().cloned() {
                blocked.entry(p).or_default().push((next, parents));
                continue;
            }
            log_commit(tx, &next.commit, &next.received_at)?;
            done.insert(&next.commit.id);
            stack.extend(blocked.remove(&next.commit.id).unwrap_or_default());
        }
    }
    tx.execute("DELETE FROM heads", [])?;
    for head in heads {
        tx.execute("INSERT INTO heads (id) VALUES (?1)", [head])?;
    }
    Ok(())
}

fn table_map(conn: &Connection, sql: &str) -> Result<BTreeMap<String, String>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

pub fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok()).collect()
}

#[cfg(test)]
mod tests;

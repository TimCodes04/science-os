use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use chrono::Utc;
use rusqlite::{params, types::Value as SqlValue, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use scios_core::{
    build_domain_dossier, build_frontier, build_topic_brief, compute_explanatory_stats,
    detect_problem_situations, epistemic_rules, generate_api_token, generate_keypair,
    hash_api_token, hash_commit_payload, hash_edge_payload, hash_unit_payload, sign_digest,
    validate_proposal_with_policies, verify_digest_signature, AuthorKind, CriticismSeverity,
    DiffCommit, DiffOp, DiffProposal, DomainDossier, DomainPolicy, Edge, EdgeKind,
    ExplanatoryStats, FrontierSnapshot, GraphSnapshot, PqKeypair, PqSignature, ProblemSituation,
    RuleDefinition, SourceRef, SyncBundle, TopicBrief, Unit, UnitKind, UnitStatus,
    ValidationResult,
};

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("science-os repository not initialized at {0}")]
    NotInitialized(PathBuf),
    #[error("science-os repository already initialized at {0}")]
    AlreadyInitialized(PathBuf),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("Serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Cryptography error: {0}")]
    Crypto(String),
    #[error("Corrupted store data: {0}")]
    Corrupted(String),
}

pub type Result<T> = std::result::Result<T, StoreError>;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QueryFilter {
    pub kind: Option<UnitKind>,
    pub status: Option<UnitStatus>,
    pub domain: Option<String>,
    pub search: Option<String>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgeWithUnit {
    pub edge: Edge,
    pub unit: Unit,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnitDetail {
    pub unit: Unit,
    pub incoming: Vec<EdgeWithUnit>,
    pub outgoing: Vec<EdgeWithUnit>,
    pub downstream_dependents: Vec<Unit>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitOutcome {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<DiffCommit>,
    pub validation: ValidationResult,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntegrityReport {
    pub ok: bool,
    pub head: Option<String>,
    pub commits_verified: usize,
    pub signatures_verified: usize,
    pub objects_verified: usize,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncImportReport {
    pub ok: bool,
    pub imported_commits: usize,
    pub skipped_commits: usize,
    pub new_head: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoStatus {
    pub root: String,
    pub head: Option<String>,
    pub key_id: Option<String>,
    pub units: usize,
    pub edges: usize,
    pub commits: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContributorRecord {
    pub handle: String,
    pub author_kind: AuthorKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub affiliation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orcid: Option<String>,
    pub key_id: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisteredContributor {
    pub contributor: ContributorRecord,
    pub api_token: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "object_type", rename_all = "snake_case")]
enum StoredObject {
    Commit(DiffCommit),
    Unit(Unit),
    Edge(Edge),
}

pub struct ScienceStore {
    root: PathBuf,
    scios_dir: PathBuf,
    objects_dir: PathBuf,
    keys_dir: PathBuf,
    head_path: PathBuf,
    conn: Connection,
}

impl ScienceStore {
    pub fn init(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        let scios_dir = root.join(".scios");
        if scios_dir.exists() {
            return Err(StoreError::AlreadyInitialized(root));
        }

        let objects_dir = scios_dir.join("objects");
        let keys_dir = scios_dir.join("keys");
        fs::create_dir_all(&objects_dir)?;
        fs::create_dir_all(&keys_dir)?;

        let head_path = scios_dir.join("HEAD");
        fs::write(&head_path, "")?;

        let db_path = scios_dir.join("index.sqlite");
        let conn = Connection::open(&db_path)?;
        let store = Self {
            root,
            scios_dir,
            objects_dir,
            keys_dir,
            head_path,
            conn,
        };
        store.init_schema()?;
        store.ensure_default_keypair()?;
        Ok(store)
    }

    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        let scios_dir = root.join(".scios");
        let db_path = scios_dir.join("index.sqlite");
        if !scios_dir.exists() || !db_path.exists() {
            return Err(StoreError::NotInitialized(root));
        }

        let objects_dir = scios_dir.join("objects");
        let keys_dir = scios_dir.join("keys");
        let head_path = scios_dir.join("HEAD");
        let conn = Connection::open(&db_path)?;
        let store = Self {
            root,
            scios_dir,
            objects_dir,
            keys_dir,
            head_path,
            conn,
        };
        store.init_schema()?;
        Ok(store)
    }

    pub fn open_or_init(root: impl AsRef<Path>) -> Result<Self> {
        let root_ref = root.as_ref();
        if root_ref.join(".scios").join("index.sqlite").exists() {
            Self::open(root_ref)
        } else {
            Self::init(root_ref)
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn scios_dir(&self) -> &Path {
        &self.scios_dir
    }

    fn init_schema(&self) -> Result<()> {
        self.conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;
            PRAGMA busy_timeout = 5000;

            CREATE TABLE IF NOT EXISTS units (
                id TEXT PRIMARY KEY,
                content_hash TEXT NOT NULL,
                kind TEXT NOT NULL,
                title TEXT NOT NULL,
                body TEXT NOT NULL,
                status TEXT NOT NULL,
                domain TEXT NOT NULL,
                tags_json TEXT NOT NULL,
                scope TEXT,
                assumptions_json TEXT NOT NULL,
                forbids_json TEXT NOT NULL,
                criticism_severity TEXT,
                measurements_json TEXT NOT NULL,
                artifacts_json TEXT NOT NULL,
                sources_json TEXT NOT NULL DEFAULT '[]',
                metadata_json TEXT NOT NULL,
                author TEXT NOT NULL,
                author_kind TEXT NOT NULL,
                version INTEGER NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS edges (
                id TEXT PRIMARY KEY,
                content_hash TEXT NOT NULL,
                source_id TEXT NOT NULL,
                target_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                rationale TEXT NOT NULL,
                weight REAL NOT NULL,
                author TEXT NOT NULL,
                author_kind TEXT NOT NULL,
                created_at TEXT NOT NULL,
                FOREIGN KEY (source_id) REFERENCES units(id) ON DELETE CASCADE,
                FOREIGN KEY (target_id) REFERENCES units(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS commits (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                id TEXT UNIQUE NOT NULL,
                parents_json TEXT NOT NULL,
                author TEXT NOT NULL,
                author_kind TEXT NOT NULL,
                message TEXT NOT NULL,
                operations_json TEXT NOT NULL,
                warnings_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                signature_json TEXT
            );

            CREATE TABLE IF NOT EXISTS policies (
                domain TEXT PRIMARY KEY,
                policy_json TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS contributors (
                handle TEXT PRIMARY KEY,
                author_kind TEXT NOT NULL,
                affiliation TEXT,
                orcid TEXT,
                token_hash TEXT UNIQUE NOT NULL,
                key_id TEXT NOT NULL,
                created_at TEXT NOT NULL
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS units_fts USING fts5(
                id UNINDEXED,
                title,
                body,
                domain,
                tags,
                scope,
                sources
            );

            CREATE INDEX IF NOT EXISTS idx_units_kind ON units(kind);
            CREATE INDEX IF NOT EXISTS idx_units_status ON units(status);
            CREATE INDEX IF NOT EXISTS idx_units_domain ON units(domain);
            CREATE INDEX IF NOT EXISTS idx_edges_source ON edges(source_id);
            CREATE INDEX IF NOT EXISTS idx_edges_target ON edges(target_id);
            CREATE INDEX IF NOT EXISTS idx_edges_kind ON edges(kind);
            ",
        )?;
        self.migrate_schema()?;
        Ok(())
    }

    fn migrate_schema(&self) -> Result<()> {
        let mut has_sources_col = false;
        {
            let mut stmt = self.conn.prepare("PRAGMA table_info(units)")?;
            let cols = stmt.query_map([], |r| r.get::<_, String>(1))?;
            for c in cols {
                if c? == "sources_json" {
                    has_sources_col = true;
                    break;
                }
            }
        }
        if !has_sources_col {
            self.conn
                .execute("ALTER TABLE units ADD COLUMN sources_json TEXT NOT NULL DEFAULT '[]'", [])?;
        }

        let mut has_fts_sources = false;
        {
            let mut stmt = self.conn.prepare("PRAGMA table_info(units_fts)")?;
            let cols = stmt.query_map([], |r| r.get::<_, String>(1))?;
            for c in cols {
                if c? == "sources" {
                    has_fts_sources = true;
                    break;
                }
            }
        }
        if !has_fts_sources {
            self.conn.execute_batch(
                "DROP TABLE IF EXISTS units_fts;
                 CREATE VIRTUAL TABLE units_fts USING fts5(
                     id UNINDEXED, title, body, domain, tags, scope, sources
                 );",
            )?;
            let mut stmt = self.conn.prepare(
                "SELECT id, title, body, domain, tags_json, scope, sources_json FROM units",
            )?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, String>(6)?,
                    ))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            for (id, title, body, domain, tags_json, scope, sources_json) in rows {
                let tags: BTreeSet<String> = serde_json::from_str(&tags_json).unwrap_or_default();
                let tags_fts = tags.into_iter().collect::<Vec<_>>().join(" ");
                let sources: Vec<SourceRef> = serde_json::from_str(&sources_json).unwrap_or_default();
                let sources_fts = Self::format_sources_fts(&sources);
                self.conn.execute(
                    "INSERT INTO units_fts (id, title, body, domain, tags, scope, sources)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        id,
                        title,
                        body,
                        domain,
                        tags_fts,
                        scope.as_deref().unwrap_or(""),
                        sources_fts
                    ],
                )?;
            }
        }
        Ok(())
    }

    fn format_sources_fts(sources: &[SourceRef]) -> String {
        sources
            .iter()
            .map(|s| {
                let title = s.title.as_deref().unwrap_or("");
                format!("{}:{} {} {}", s.scheme, s.id, s.id, title)
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn contributor_key_name(handle: &str) -> String {
        let sanitized: String = handle
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c.to_ascii_lowercase()
                } else {
                    '_'
                }
            })
            .collect();
        format!("contributor_{sanitized}")
    }

    fn validate_handle(handle: &str) -> Result<String> {
        let trimmed = handle.trim().trim_start_matches('@');
        if trimmed.len() < 2 || trimmed.len() > 48 {
            return Err(StoreError::Crypto(
                "Contributor handle must be 2–48 characters.".to_string(),
            ));
        }
        if !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
        {
            return Err(StoreError::Crypto(
                "Contributor handle may contain only letters, digits, '.', '_', and '-'."
                    .to_string(),
            ));
        }
        Ok(trimmed.to_string())
    }

    /// Register a new contributor with a dedicated ML-DSA-65 keypair and personal bearer token.
    pub fn register_contributor(
        &self,
        handle: &str,
        author_kind: AuthorKind,
        affiliation: Option<&str>,
        orcid: Option<&str>,
    ) -> Result<RegisteredContributor> {
        let clean_handle = Self::validate_handle(handle)?;
        if self.get_contributor(&clean_handle)?.is_some() {
            return Err(StoreError::Crypto(format!(
                "Contributor handle \"{clean_handle}\" is already registered."
            )));
        }

        let key_name = Self::contributor_key_name(&clean_handle);
        let key_path = self.keys_dir.join(format!("{key_name}.ml-dsa-65.json"));
        let kp = if key_path.exists() {
            self.load_keypair(&key_name)?
        } else {
            self.generate_and_save_key(&key_name)?
        };

        let api_token = generate_api_token().map_err(StoreError::Crypto)?;
        let token_hash = hash_api_token(&api_token);
        let created_at = Utc::now().to_rfc3339();
        let clean_aff = affiliation.map(str::trim).filter(|s| !s.is_empty());
        let clean_orcid = orcid.map(str::trim).filter(|s| !s.is_empty());

        self.conn.execute(
            "INSERT INTO contributors (handle, author_kind, affiliation, orcid, token_hash, key_id, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                clean_handle,
                author_kind.as_str(),
                clean_aff,
                clean_orcid,
                token_hash,
                kp.key_id,
                created_at
            ],
        )?;

        Ok(RegisteredContributor {
            contributor: ContributorRecord {
                handle: clean_handle,
                author_kind,
                affiliation: clean_aff.map(ToString::to_string),
                orcid: clean_orcid.map(ToString::to_string),
                key_id: kp.key_id,
                created_at,
            },
            api_token,
        })
    }

    pub fn authenticate_token(&self, token: &str) -> Result<Option<ContributorRecord>> {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let hash = hash_api_token(trimmed);
        self.conn
            .query_row(
                "SELECT handle, author_kind, affiliation, orcid, key_id, created_at
                 FROM contributors WHERE token_hash = ?1",
                params![hash],
                |row| {
                    let ak_str: String = row.get(1)?;
                    let author_kind: AuthorKind =
                        serde_json::from_value(serde_json::Value::String(ak_str))
                            .unwrap_or(AuthorKind::Human);
                    Ok(ContributorRecord {
                        handle: row.get(0)?,
                        author_kind,
                        affiliation: row.get(2)?,
                        orcid: row.get(3)?,
                        key_id: row.get(4)?,
                        created_at: row.get(5)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn get_contributor(&self, handle: &str) -> Result<Option<ContributorRecord>> {
        let clean = handle.trim().trim_start_matches('@');
        self.conn
            .query_row(
                "SELECT handle, author_kind, affiliation, orcid, key_id, created_at
                 FROM contributors WHERE LOWER(handle) = LOWER(?1)",
                params![clean],
                |row| {
                    let ak_str: String = row.get(1)?;
                    let author_kind: AuthorKind =
                        serde_json::from_value(serde_json::Value::String(ak_str))
                            .unwrap_or(AuthorKind::Human);
                    Ok(ContributorRecord {
                        handle: row.get(0)?,
                        author_kind,
                        affiliation: row.get(2)?,
                        orcid: row.get(3)?,
                        key_id: row.get(4)?,
                        created_at: row.get(5)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn list_contributors(&self) -> Result<Vec<ContributorRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT handle, author_kind, affiliation, orcid, key_id, created_at
             FROM contributors ORDER BY created_at DESC",
        )?;
        let rows = stmt
            .query_map([], |row| {
                let ak_str: String = row.get(1)?;
                let author_kind: AuthorKind =
                    serde_json::from_value(serde_json::Value::String(ak_str))
                        .unwrap_or(AuthorKind::Human);
                Ok(ContributorRecord {
                    handle: row.get(0)?,
                    author_kind,
                    affiliation: row.get(2)?,
                    orcid: row.get(3)?,
                    key_id: row.get(4)?,
                    created_at: row.get(5)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    fn default_key_path(&self) -> PathBuf {
        self.keys_dir.join("default.ml-dsa-65.json")
    }

    pub fn ensure_default_keypair(&self) -> Result<PqKeypair> {
        let key_path = self.default_key_path();
        if key_path.exists() {
            let raw = fs::read_to_string(&key_path)?;
            return Ok(serde_json::from_str(&raw)?);
        }
        self.generate_and_save_key("default")
    }

    pub fn generate_and_save_key(&self, name: &str) -> Result<PqKeypair> {
        fs::create_dir_all(&self.keys_dir)?;
        let kp = generate_keypair().map_err(StoreError::Crypto)?;
        let path = self.keys_dir.join(format!("{name}.ml-dsa-65.json"));
        let bytes = serde_json::to_vec_pretty(&kp)?;
        fs::write(&path, bytes)?;
        #[cfg(unix)]
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        Ok(kp)
    }

    pub fn load_keypair(&self, name: &str) -> Result<PqKeypair> {
        let path = self.keys_dir.join(format!("{name}.ml-dsa-65.json"));
        let raw = fs::read_to_string(&path)?;
        Ok(serde_json::from_str(&raw)?)
    }

    pub fn head(&self) -> Result<Option<String>> {
        if !self.head_path.exists() {
            return Ok(None);
        }
        let raw = fs::read_to_string(&self.head_path)?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            Ok(None)
        } else {
            Ok(Some(trimmed.to_string()))
        }
    }

    fn object_path(&self, hash: &str) -> PathBuf {
        let prefix = if hash.len() >= 2 { &hash[..2] } else { "00" };
        self.objects_dir.join(prefix).join(format!("{hash}.json"))
    }

    fn write_object(&self, hash: &str, obj: &StoredObject) -> Result<()> {
        let path = self.object_path(hash);
        if path.exists() {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(obj)?;
        let tmp_path = path.with_extension(format!("tmp.{}", std::process::id()));
        fs::write(&tmp_path, bytes)?;
        fs::rename(tmp_path, path)?;
        Ok(())
    }

    fn write_head_atomic(&self, hash: &str) -> Result<()> {
        let tmp_path = self
            .head_path
            .with_extension(format!("tmp.{}", std::process::id()));
        fs::write(&tmp_path, format!("{hash}\n"))?;
        fs::rename(tmp_path, &self.head_path)?;
        Ok(())
    }

    fn read_object(&self, hash: &str) -> Result<StoredObject> {
        let path = self.object_path(hash);
        let raw = fs::read(&path)?;
        let parsed: StoredObject = serde_json::from_slice(&raw)?;
        Ok(parsed)
    }

    pub fn list_rules(&self) -> Vec<RuleDefinition> {
        epistemic_rules()
    }

    pub fn set_domain_policy(&self, policy: &DomainPolicy) -> Result<()> {
        self.conn.execute(
            "INSERT INTO policies (domain, policy_json) VALUES (?1, ?2)
             ON CONFLICT(domain) DO UPDATE SET policy_json = excluded.policy_json",
            params![policy.domain.to_lowercase(), serde_json::to_string(policy)?],
        )?;
        Ok(())
    }

    pub fn list_domain_policies(&self) -> Result<Vec<DomainPolicy>> {
        let mut stmt = self
            .conn
            .prepare("SELECT policy_json FROM policies ORDER BY domain ASC")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(serde_json::from_str(&row?)?);
        }
        Ok(out)
    }

    pub fn status(&self) -> Result<RepoStatus> {
        let units: usize = self
            .conn
            .query_row("SELECT COUNT(*) FROM units", [], |r| r.get(0))?;
        let edges: usize = self
            .conn
            .query_row("SELECT COUNT(*) FROM edges", [], |r| r.get(0))?;
        let commits: usize =
            self.conn
                .query_row("SELECT COUNT(*) FROM commits", [], |r| r.get(0))?;
        let key_id = if self.default_key_path().exists() {
            self.load_keypair("default").ok().map(|k| k.key_id)
        } else {
            None
        };
        Ok(RepoStatus {
            root: self.root.display().to_string(),
            head: self.head()?,
            key_id,
            units,
            edges,
            commits,
        })
    }

    fn row_to_unit(row: &rusqlite::Row<'_>) -> rusqlite::Result<Unit> {
        let kind_str: String = row.get(2)?;
        let status_str: String = row.get(5)?;
        let tags_json: String = row.get(7)?;
        let assumptions_json: String = row.get(9)?;
        let forbids_json: String = row.get(10)?;
        let crit_sev_str: Option<String> = row.get(11)?;
        let measurements_json: String = row.get(12)?;
        let artifacts_json: String = row.get(13)?;
        let sources_json: String = row.get(14)?;
        let metadata_json: String = row.get(15)?;
        let author_kind_str: String = row.get(17)?;

        let kind: UnitKind = serde_json::from_value(serde_json::Value::String(kind_str))
            .map_err(|e| rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, Box::new(e)))?;
        let status: UnitStatus = serde_json::from_value(serde_json::Value::String(status_str))
            .map_err(|e| rusqlite::Error::FromSqlConversionFailure(5, rusqlite::types::Type::Text, Box::new(e)))?;
        let author_kind: AuthorKind = serde_json::from_value(serde_json::Value::String(author_kind_str))
            .map_err(|e| rusqlite::Error::FromSqlConversionFailure(17, rusqlite::types::Type::Text, Box::new(e)))?;
        let criticism_severity: Option<CriticismSeverity> = match crit_sev_str {
            Some(s) => Some(
                serde_json::from_value(serde_json::Value::String(s)).map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(11, rusqlite::types::Type::Text, Box::new(e))
                })?,
            ),
            None => None,
        };

        Ok(Unit {
            id: row.get(0)?,
            content_hash: row.get(1)?,
            kind,
            title: row.get(3)?,
            body: row.get(4)?,
            status,
            domain: row.get(6)?,
            tags: serde_json::from_str(&tags_json).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(7, rusqlite::types::Type::Text, Box::new(e))
            })?,
            scope: row.get(8)?,
            assumptions: serde_json::from_str(&assumptions_json).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(9, rusqlite::types::Type::Text, Box::new(e))
            })?,
            forbids: serde_json::from_str(&forbids_json).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(10, rusqlite::types::Type::Text, Box::new(e))
            })?,
            criticism_severity,
            measurements: serde_json::from_str(&measurements_json).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(12, rusqlite::types::Type::Text, Box::new(e))
            })?,
            artifacts: serde_json::from_str(&artifacts_json).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(13, rusqlite::types::Type::Text, Box::new(e))
            })?,
            sources: serde_json::from_str(&sources_json).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(14, rusqlite::types::Type::Text, Box::new(e))
            })?,
            metadata: serde_json::from_str(&metadata_json).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(15, rusqlite::types::Type::Text, Box::new(e))
            })?,
            author: row.get(16)?,
            author_kind,
            version: row.get(18)?,
            created_at: row.get(19)?,
            updated_at: row.get(20)?,
        })
    }

    fn row_to_edge(row: &rusqlite::Row<'_>) -> rusqlite::Result<Edge> {
        let kind_str: String = row.get(4)?;
        let author_kind_str: String = row.get(8)?;
        let kind: EdgeKind = serde_json::from_value(serde_json::Value::String(kind_str))
            .map_err(|e| rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e)))?;
        let author_kind: AuthorKind = serde_json::from_value(serde_json::Value::String(author_kind_str))
            .map_err(|e| rusqlite::Error::FromSqlConversionFailure(8, rusqlite::types::Type::Text, Box::new(e)))?;

        Ok(Edge {
            id: row.get(0)?,
            content_hash: row.get(1)?,
            source_id: row.get(2)?,
            target_id: row.get(3)?,
            kind,
            rationale: row.get(5)?,
            weight: row.get(6)?,
            author: row.get(7)?,
            author_kind,
            created_at: row.get(9)?,
        })
    }

    pub fn snapshot(&self) -> Result<GraphSnapshot> {
        let mut unit_stmt = self.conn.prepare(
            "SELECT id, content_hash, kind, title, body, status, domain, tags_json, scope,
                    assumptions_json, forbids_json, criticism_severity, measurements_json,
                    artifacts_json, sources_json, metadata_json, author, author_kind, version, created_at, updated_at
             FROM units ORDER BY created_at ASC, id ASC",
        )?;
        let units = unit_stmt
            .query_map([], Self::row_to_unit)?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut edge_stmt = self.conn.prepare(
            "SELECT id, content_hash, source_id, target_id, kind, rationale, weight, author, author_kind, created_at
             FROM edges ORDER BY created_at ASC, id ASC",
        )?;
        let edges = edge_stmt
            .query_map([], Self::row_to_edge)?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        Ok(GraphSnapshot { units, edges })
    }

    fn extract_search_tokens(raw: &str) -> Vec<String> {
        const STOP_WORDS: &[&str] = &[
            "a", "an", "the", "is", "are", "was", "were", "do", "does", "did", "how", "why",
            "what", "when", "where", "who", "which", "in", "of", "on", "to", "for", "with", "by",
            "from", "at", "and", "or", "about", "can", "we", "still", "really", "real", "into",
            "that", "this", "it", "be", "have", "has", "not", "no",
        ];

        let all_tokens: Vec<String> = raw
            .split(|c: char| !c.is_alphanumeric() && c != '-')
            .map(|t| t.trim_matches('-').replace('"', ""))
            .filter(|t| !t.is_empty())
            .collect();

        if all_tokens.is_empty() {
            return all_tokens;
        }

        let filtered: Vec<String> = all_tokens
            .iter()
            .filter(|t| {
                let lower = t.to_ascii_lowercase();
                !STOP_WORDS.contains(&lower.as_str())
            })
            .cloned()
            .collect();

        if filtered.is_empty() {
            all_tokens
        } else {
            filtered
        }
    }

    fn format_fts_query(tokens: &[String], operator: &str) -> Option<String> {
        if tokens.is_empty() {
            None
        } else {
            Some(
                tokens
                    .iter()
                    .map(|t| format!("\"{t}\"*"))
                    .collect::<Vec<_>>()
                    .join(&format!(" {operator} ")),
            )
        }
    }

    fn execute_query_units(
        &self,
        filter: &QueryFilter,
        fts_expr: Option<&str>,
    ) -> Result<Vec<Unit>> {
        let mut clauses: Vec<String> = Vec::new();
        let mut bind_values: Vec<SqlValue> = Vec::new();

        if let Some(kind) = filter.kind {
            clauses.push("u.kind = ?".to_string());
            bind_values.push(SqlValue::Text(kind.as_str().to_string()));
        }
        if let Some(status) = filter.status {
            clauses.push("u.status = ?".to_string());
            bind_values.push(SqlValue::Text(status.as_str().to_string()));
        }
        if let Some(domain) = filter
            .domain
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            clauses.push("LOWER(u.domain) = LOWER(?)".to_string());
            bind_values.push(SqlValue::Text(domain.to_string()));
        }

        let mut sql = if let Some(fts_q) = fts_expr {
            clauses.push("units_fts MATCH ?".to_string());
            bind_values.push(SqlValue::Text(fts_q.to_string()));
            "SELECT u.id, u.content_hash, u.kind, u.title, u.body, u.status, u.domain, u.tags_json, u.scope,
                    u.assumptions_json, u.forbids_json, u.criticism_severity, u.measurements_json,
                    u.artifacts_json, u.sources_json, u.metadata_json, u.author, u.author_kind, u.version, u.created_at, u.updated_at
             FROM units u
             JOIN units_fts ON units_fts.id = u.id"
                .to_string()
        } else {
            "SELECT u.id, u.content_hash, u.kind, u.title, u.body, u.status, u.domain, u.tags_json, u.scope,
                    u.assumptions_json, u.forbids_json, u.criticism_severity, u.measurements_json,
                    u.artifacts_json, u.sources_json, u.metadata_json, u.author, u.author_kind, u.version, u.created_at, u.updated_at
             FROM units u"
                .to_string()
        };

        if !clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&clauses.join(" AND "));
        }
        if fts_expr.is_some() {
            sql.push_str(" ORDER BY bm25(units_fts) ASC, u.created_at ASC, u.id ASC");
        } else {
            sql.push_str(" ORDER BY u.created_at ASC, u.id ASC");
        }

        if let Some(limit) = filter.limit {
            sql.push_str(" LIMIT ?");
            bind_values.push(SqlValue::Integer(limit as i64));
            if let Some(offset) = filter.offset {
                sql.push_str(" OFFSET ?");
                bind_values.push(SqlValue::Integer(offset as i64));
            }
        }

        let mut stmt = self.conn.prepare(&sql)?;
        let units = stmt
            .query_map(rusqlite::params_from_iter(bind_values.iter()), Self::row_to_unit)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(units)
    }

    /// Indexed SQL + FTS5 query with natural-language stop-word filtering & BM25 fallback.
    pub fn query(&self, filter: &QueryFilter) -> Result<GraphSnapshot> {
        let tokens = filter
            .search
            .as_deref()
            .map(Self::extract_search_tokens)
            .unwrap_or_default();

        let units = if tokens.is_empty() {
            self.execute_query_units(filter, None)?
        } else {
            let and_expr = Self::format_fts_query(&tokens, "AND");
            let mut found = self.execute_query_units(filter, and_expr.as_deref())?;
            if found.is_empty() && tokens.len() >= 2 {
                let or_expr = Self::format_fts_query(&tokens, "OR");
                found = self.execute_query_units(filter, or_expr.as_deref())?;
            }
            found
        };

        if units.is_empty() {
            return Ok(GraphSnapshot {
                units,
                edges: Vec::new(),
            });
        }

        // Fetch only edges whose endpoints are in the returned unit set
        let placeholders = vec!["?"; units.len()].join(", ");
        let edge_sql = format!(
            "SELECT id, content_hash, source_id, target_id, kind, rationale, weight, author, author_kind, created_at
             FROM edges
             WHERE source_id IN ({placeholders}) AND target_id IN ({placeholders})
             ORDER BY created_at ASC, id ASC"
        );
        let mut edge_params: Vec<SqlValue> = Vec::with_capacity(units.len() * 2);
        for u in &units {
            edge_params.push(SqlValue::Text(u.id.clone()));
        }
        for u in &units {
            edge_params.push(SqlValue::Text(u.id.clone()));
        }

        let mut edge_stmt = self.conn.prepare(&edge_sql)?;
        let edges = edge_stmt
            .query_map(rusqlite::params_from_iter(edge_params.iter()), Self::row_to_edge)?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        Ok(GraphSnapshot { units, edges })
    }

    fn get_unit(&self, id: &str) -> Result<Option<Unit>> {
        self.conn
            .query_row(
                "SELECT id, content_hash, kind, title, body, status, domain, tags_json, scope,
                        assumptions_json, forbids_json, criticism_severity, measurements_json,
                        artifacts_json, sources_json, metadata_json, author, author_kind, version, created_at, updated_at
                 FROM units WHERE id = ?1",
                params![id],
                Self::row_to_unit,
            )
            .optional()
            .map_err(Into::into)
    }

    /// Targeted indexed lookup for a unit, its 1-hop neighbors, and downstream depends_on lineage.
    pub fn get_unit_detail(&self, id: &str) -> Result<Option<UnitDetail>> {
        let Some(unit) = self.get_unit(id)? else {
            return Ok(None);
        };

        let mut inc_stmt = self.conn.prepare(
            "SELECT e.id, e.content_hash, e.source_id, e.target_id, e.kind, e.rationale, e.weight, e.author, e.author_kind, e.created_at,
                    u.id, u.content_hash, u.kind, u.title, u.body, u.status, u.domain, u.tags_json, u.scope,
                    u.assumptions_json, u.forbids_json, u.criticism_severity, u.measurements_json,
                    u.artifacts_json, u.sources_json, u.metadata_json, u.author, u.author_kind, u.version, u.created_at, u.updated_at
             FROM edges e
             JOIN units u ON u.id = e.source_id
             WHERE e.target_id = ?1
             ORDER BY e.created_at ASC, e.id ASC",
        )?;

        let incoming = inc_stmt
            .query_map(params![id], |row| {
                let edge = Self::row_to_edge(row)?;
                let src = Unit {
                    id: row.get(10)?,
                    content_hash: row.get(11)?,
                    kind: serde_json::from_value(serde_json::Value::String(row.get(12)?)).unwrap(),
                    title: row.get(13)?,
                    body: row.get(14)?,
                    status: serde_json::from_value(serde_json::Value::String(row.get(15)?)).unwrap(),
                    domain: row.get(16)?,
                    tags: serde_json::from_str(&row.get::<_, String>(17)?).unwrap_or_default(),
                    scope: row.get(18)?,
                    assumptions: serde_json::from_str(&row.get::<_, String>(19)?).unwrap_or_default(),
                    forbids: serde_json::from_str(&row.get::<_, String>(20)?).unwrap_or_default(),
                    criticism_severity: row
                        .get::<_, Option<String>>(21)?
                        .and_then(|s| serde_json::from_value(serde_json::Value::String(s)).ok()),
                    measurements: serde_json::from_str(&row.get::<_, String>(22)?).unwrap_or_default(),
                    artifacts: serde_json::from_str(&row.get::<_, String>(23)?).unwrap_or_default(),
                    sources: serde_json::from_str(&row.get::<_, String>(24)?).unwrap_or_default(),
                    metadata: serde_json::from_str(&row.get::<_, String>(25)?).unwrap_or_default(),
                    author: row.get(26)?,
                    author_kind: serde_json::from_value(serde_json::Value::String(row.get(27)?))
                        .unwrap_or(AuthorKind::Agent),
                    version: row.get(28)?,
                    created_at: row.get(29)?,
                    updated_at: row.get(30)?,
                };
                Ok(EdgeWithUnit { edge, unit: src })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut out_stmt = self.conn.prepare(
            "SELECT e.id, e.content_hash, e.source_id, e.target_id, e.kind, e.rationale, e.weight, e.author, e.author_kind, e.created_at,
                    u.id, u.content_hash, u.kind, u.title, u.body, u.status, u.domain, u.tags_json, u.scope,
                    u.assumptions_json, u.forbids_json, u.criticism_severity, u.measurements_json,
                    u.artifacts_json, u.sources_json, u.metadata_json, u.author, u.author_kind, u.version, u.created_at, u.updated_at
             FROM edges e
             JOIN units u ON u.id = e.target_id
             WHERE e.source_id = ?1
             ORDER BY e.created_at ASC, e.id ASC",
        )?;

        let outgoing = out_stmt
            .query_map(params![id], |row| {
                let edge = Self::row_to_edge(row)?;
                let tgt = Unit {
                    id: row.get(10)?,
                    content_hash: row.get(11)?,
                    kind: serde_json::from_value(serde_json::Value::String(row.get(12)?)).unwrap(),
                    title: row.get(13)?,
                    body: row.get(14)?,
                    status: serde_json::from_value(serde_json::Value::String(row.get(15)?)).unwrap(),
                    domain: row.get(16)?,
                    tags: serde_json::from_str(&row.get::<_, String>(17)?).unwrap_or_default(),
                    scope: row.get(18)?,
                    assumptions: serde_json::from_str(&row.get::<_, String>(19)?).unwrap_or_default(),
                    forbids: serde_json::from_str(&row.get::<_, String>(20)?).unwrap_or_default(),
                    criticism_severity: row
                        .get::<_, Option<String>>(21)?
                        .and_then(|s| serde_json::from_value(serde_json::Value::String(s)).ok()),
                    measurements: serde_json::from_str(&row.get::<_, String>(22)?).unwrap_or_default(),
                    artifacts: serde_json::from_str(&row.get::<_, String>(23)?).unwrap_or_default(),
                    sources: serde_json::from_str(&row.get::<_, String>(24)?).unwrap_or_default(),
                    metadata: serde_json::from_str(&row.get::<_, String>(25)?).unwrap_or_default(),
                    author: row.get(26)?,
                    author_kind: serde_json::from_value(serde_json::Value::String(row.get(27)?))
                        .unwrap_or(AuthorKind::Agent),
                    version: row.get(28)?,
                    created_at: row.get(29)?,
                    updated_at: row.get(30)?,
                };
                Ok(EdgeWithUnit { edge, unit: tgt })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        // Indexed BFS for downstream depends_on lineage
        let mut visited = BTreeSet::new();
        visited.insert(id.to_string());
        let mut queue = VecDeque::new();
        queue.push_back(id.to_string());
        let mut downstream_dependents = Vec::new();
        let mut dep_stmt = self
            .conn
            .prepare("SELECT source_id FROM edges WHERE target_id = ?1 AND kind = 'depends_on'")?;

        while let Some(curr) = queue.pop_front() {
            let dep_ids = dep_stmt
                .query_map(params![curr], |r| r.get::<_, String>(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            for dep_id in dep_ids {
                if visited.insert(dep_id.clone()) {
                    if let Some(dep_unit) = self.get_unit(&dep_id)? {
                        downstream_dependents.push(dep_unit);
                        queue.push_back(dep_id);
                    }
                }
            }
        }

        Ok(Some(UnitDetail {
            unit,
            incoming,
            outgoing,
            downstream_dependents,
        }))
    }

    pub fn validate_diff(&self, proposal: &DiffProposal) -> Result<ValidationResult> {
        let snap = self.snapshot()?;
        let policies = self.list_domain_policies()?;
        Ok(validate_proposal_with_policies(&snap, proposal, &policies))
    }

    pub fn commit_diff(&mut self, proposal: &DiffProposal) -> Result<CommitOutcome> {
        let local_handle = self
            .get_contributor(&proposal.author)?
            .map(|c| c.handle);
        self.commit_diff_as(proposal, local_handle.as_deref())
    }

    pub fn commit_diff_as(
        &mut self,
        proposal: &DiffProposal,
        contributor_handle: Option<&str>,
    ) -> Result<CommitOutcome> {
        if let Some(handle) = contributor_handle {
            let mut attributed = proposal.clone();
            if let Some(rec) = self.get_contributor(handle)? {
                attributed.author = rec.handle;
                attributed.author_kind = rec.author_kind;
            } else {
                attributed.author = handle.to_string();
            }
            let key_name = Self::contributor_key_name(&attributed.author);
            let kp = if self.keys_dir.join(format!("{key_name}.ml-dsa-65.json")).exists() {
                self.load_keypair(&key_name)?
            } else {
                self.ensure_default_keypair()?
            };
            self.commit_diff_with_key(&attributed, Some(&kp))
        } else {
            let kp = self.ensure_default_keypair()?;
            self.commit_diff_with_key(proposal, Some(&kp))
        }
    }

    pub fn commit_diff_with_key(
        &mut self,
        proposal: &DiffProposal,
        signing_key: Option<&PqKeypair>,
    ) -> Result<CommitOutcome> {
        let snap = self.snapshot()?;
        let policies = self.list_domain_policies()?;
        let validation = validate_proposal_with_policies(&snap, proposal, &policies);
        if !validation.valid {
            return Ok(CommitOutcome {
                ok: false,
                commit: None,
                validation,
            });
        }

        let parents: Vec<String> = match self.head()? {
            Some(h) => vec![h],
            None => Vec::new(),
        };
        let now = Utc::now().to_rfc3339();
        let mut commit = DiffCommit {
            id: String::new(),
            parents,
            author: proposal.author.clone(),
            author_kind: proposal.author_kind,
            message: proposal.message.clone(),
            operations: validation.resolved_operations.clone(),
            warnings: validation.warnings.clone(),
            created_at: now,
            signature: None,
        };
        commit.id = hash_commit_payload(&commit);
        if let Some(kp) = signing_key {
            commit.signature = Some(sign_digest(&commit.id, kp).map_err(StoreError::Crypto)?);
        }

        self.apply_verified_commit(&commit, &snap.units)?;

        Ok(CommitOutcome {
            ok: true,
            commit: Some(commit),
            validation,
        })
    }

    fn apply_verified_commit(&mut self, commit: &DiffCommit, existing_units: &[Unit]) -> Result<()> {
        let mut unit_map: BTreeMap<String, Unit> = existing_units
            .iter()
            .cloned()
            .map(|u| (u.id.clone(), u))
            .collect();
        let mut mutated_units = Vec::new();
        let mut added_edges = Vec::new();
        let mut removed_edge_ids = Vec::new();

        for op in &commit.operations {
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
                    let assigned_id = id.clone().ok_or_else(|| {
                        StoreError::Corrupted("resolved AddUnit missing id".to_string())
                    })?;
                    let mut unit = Unit {
                        id: assigned_id.clone(),
                        content_hash: String::new(),
                        kind: *kind,
                        title: title.clone(),
                        body: body.clone(),
                        status: status.unwrap_or(UnitStatus::Active),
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
                        author: commit.author.clone(),
                        author_kind: commit.author_kind,
                        version: 1,
                        created_at: commit.created_at.clone(),
                        updated_at: commit.created_at.clone(),
                    };
                    unit.content_hash = hash_unit_payload(&unit);
                    self.write_object(&unit.content_hash, &StoredObject::Unit(unit.clone()))?;
                    unit_map.insert(assigned_id, unit.clone());
                    mutated_units.push((true, unit));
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
                    let mut unit = unit_map.get(id).cloned().ok_or_else(|| {
                        StoreError::Corrupted(format!("missing unit {id} during commit"))
                    })?;
                    if let Some(t) = title {
                        unit.title = t.clone();
                    }
                    if let Some(b) = body {
                        unit.body = b.clone();
                    }
                    if let Some(s) = status {
                        unit.status = *s;
                    }
                    if let Some(d) = domain {
                        unit.domain = d.clone();
                    }
                    if let Some(tg) = tags {
                        unit.tags = tg.clone();
                    }
                    if let Some(sc) = scope {
                        unit.scope = Some(sc.clone());
                    }
                    if let Some(a) = assumptions {
                        unit.assumptions = a.clone();
                    }
                    if let Some(f) = forbids {
                        unit.forbids = f.clone();
                    }
                    if let Some(cs) = criticism_severity {
                        unit.criticism_severity = Some(*cs);
                    }
                    if let Some(m) = measurements {
                        unit.measurements = m.clone();
                    }
                    if let Some(art) = artifacts {
                        unit.artifacts = art.clone();
                    }
                    if let Some(src) = sources {
                        unit.sources = src.clone();
                    }
                    if let Some(meta) = metadata {
                        unit.metadata = meta.clone();
                    }
                    unit.version += 1;
                    unit.updated_at = commit.created_at.clone();
                    unit.content_hash = hash_unit_payload(&unit);
                    self.write_object(&unit.content_hash, &StoredObject::Unit(unit.clone()))?;
                    unit_map.insert(id.clone(), unit.clone());
                    mutated_units.push((false, unit));
                }
                DiffOp::AddEdge {
                    id,
                    source_id,
                    target_id,
                    kind,
                    rationale,
                    weight,
                } => {
                    let assigned_id = id.clone().ok_or_else(|| {
                        StoreError::Corrupted("resolved AddEdge missing id".to_string())
                    })?;
                    let mut edge = Edge {
                        id: assigned_id,
                        content_hash: String::new(),
                        source_id: source_id.clone(),
                        target_id: target_id.clone(),
                        kind: *kind,
                        rationale: rationale.clone(),
                        weight: *weight,
                        author: commit.author.clone(),
                        author_kind: commit.author_kind,
                        created_at: commit.created_at.clone(),
                    };
                    edge.content_hash = hash_edge_payload(&edge);
                    self.write_object(&edge.content_hash, &StoredObject::Edge(edge.clone()))?;
                    added_edges.push(edge);
                }
                DiffOp::RemoveEdge { id } => {
                    removed_edge_ids.push(id.clone());
                }
            }
        }

        self.write_object(&commit.id, &StoredObject::Commit(commit.clone()))?;

        let tx = self.conn.transaction()?;
        for (is_insert, unit) in &mutated_units {
            let tags_json = serde_json::to_string(&unit.tags)?;
            let tags_fts = unit.tags.iter().cloned().collect::<Vec<_>>().join(" ");
            let assumptions_json = serde_json::to_string(&unit.assumptions)?;
            let forbids_json = serde_json::to_string(&unit.forbids)?;
            let measurements_json = serde_json::to_string(&unit.measurements)?;
            let artifacts_json = serde_json::to_string(&unit.artifacts)?;
            let sources_json = serde_json::to_string(&unit.sources)?;
            let sources_fts = Self::format_sources_fts(&unit.sources);
            let metadata_json = serde_json::to_string(&unit.metadata)?;
            let crit_sev = unit.criticism_severity.map(|s| s.as_str().to_string());

            if *is_insert {
                tx.execute(
                    "INSERT INTO units (
                        id, content_hash, kind, title, body, status, domain, tags_json, scope,
                        assumptions_json, forbids_json, criticism_severity, measurements_json,
                        artifacts_json, sources_json, metadata_json, author, author_kind, version, created_at, updated_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)",
                    params![
                        unit.id,
                        unit.content_hash,
                        unit.kind.as_str(),
                        unit.title,
                        unit.body,
                        unit.status.as_str(),
                        unit.domain,
                        tags_json,
                        unit.scope,
                        assumptions_json,
                        forbids_json,
                        crit_sev,
                        measurements_json,
                        artifacts_json,
                        sources_json,
                        metadata_json,
                        unit.author,
                        unit.author_kind.as_str(),
                        unit.version,
                        unit.created_at,
                        unit.updated_at,
                    ],
                )?;
                tx.execute(
                    "INSERT INTO units_fts (id, title, body, domain, tags, scope, sources) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        unit.id,
                        unit.title,
                        unit.body,
                        unit.domain,
                        tags_fts,
                        unit.scope.as_deref().unwrap_or(""),
                        sources_fts
                    ],
                )?;
            } else {
                tx.execute(
                    "UPDATE units SET
                        content_hash = ?1, title = ?2, body = ?3, status = ?4, domain = ?5,
                        tags_json = ?6, scope = ?7, assumptions_json = ?8, forbids_json = ?9,
                        criticism_severity = ?10, measurements_json = ?11, artifacts_json = ?12,
                        sources_json = ?13, metadata_json = ?14, updated_at = ?15, version = ?16
                     WHERE id = ?17",
                    params![
                        unit.content_hash,
                        unit.title,
                        unit.body,
                        unit.status.as_str(),
                        unit.domain,
                        tags_json,
                        unit.scope,
                        assumptions_json,
                        forbids_json,
                        crit_sev,
                        measurements_json,
                        artifacts_json,
                        sources_json,
                        metadata_json,
                        unit.updated_at,
                        unit.version,
                        unit.id,
                    ],
                )?;
                tx.execute("DELETE FROM units_fts WHERE id = ?1", params![unit.id])?;
                tx.execute(
                    "INSERT INTO units_fts (id, title, body, domain, tags, scope, sources) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        unit.id,
                        unit.title,
                        unit.body,
                        unit.domain,
                        tags_fts,
                        unit.scope.as_deref().unwrap_or(""),
                        sources_fts
                    ],
                )?;
            }
        }

        for edge in &added_edges {
            tx.execute(
                "INSERT INTO edges (
                    id, content_hash, source_id, target_id, kind, rationale, weight, author, author_kind, created_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    edge.id,
                    edge.content_hash,
                    edge.source_id,
                    edge.target_id,
                    edge.kind.as_str(),
                    edge.rationale,
                    edge.weight,
                    edge.author,
                    edge.author_kind.as_str(),
                    edge.created_at,
                ],
            )?;
        }

        for edge_id in &removed_edge_ids {
            tx.execute("DELETE FROM edges WHERE id = ?1", params![edge_id])?;
        }

        let sig_json = commit
            .signature
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;

        tx.execute(
            "INSERT INTO commits (id, parents_json, author, author_kind, message, operations_json, warnings_json, created_at, signature_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                commit.id,
                serde_json::to_string(&commit.parents)?,
                commit.author,
                commit.author_kind.as_str(),
                commit.message,
                serde_json::to_string(&commit.operations)?,
                serde_json::to_string(&commit.warnings)?,
                commit.created_at,
                sig_json,
            ],
        )?;

        tx.commit()?;
        self.write_head_atomic(&commit.id)?;
        Ok(())
    }

    pub fn list_commits(&self, limit: usize) -> Result<Vec<DiffCommit>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, parents_json, author, author_kind, message, operations_json, warnings_json, created_at, signature_json
             FROM commits ORDER BY seq DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, Option<String>>(8)?,
            ))
        })?;

        let mut commits = Vec::new();
        for row in rows {
            let (
                id,
                parents_json,
                author,
                author_kind_str,
                message,
                ops_json,
                warns_json,
                created_at,
                sig_json,
            ) = row?;
            let author_kind: AuthorKind =
                serde_json::from_value(serde_json::Value::String(author_kind_str))?;
            let signature: Option<PqSignature> = sig_json
                .as_deref()
                .map(serde_json::from_str)
                .transpose()?;
            commits.push(DiffCommit {
                id,
                parents: serde_json::from_str(&parents_json)?,
                author,
                author_kind,
                message,
                operations: serde_json::from_str(&ops_json)?,
                warnings: serde_json::from_str(&warns_json)?,
                created_at,
                signature,
            });
        }
        Ok(commits)
    }

    pub fn problem_situations(&self) -> Result<Vec<ProblemSituation>> {
        let snap = self.snapshot()?;
        Ok(detect_problem_situations(&snap))
    }

    pub fn explanatory_stats(&self) -> Result<Vec<ExplanatoryStats>> {
        let snap = self.snapshot()?;
        Ok(compute_explanatory_stats(&snap))
    }

    fn load_neighborhood(
        &self,
        seed_ids: &[String],
        hops: usize,
        max_units: usize,
    ) -> Result<GraphSnapshot> {
        let mut visited: BTreeSet<String> = BTreeSet::new();
        let mut frontier: Vec<String> = Vec::new();
        for id in seed_ids {
            if visited.len() >= max_units {
                break;
            }
            if visited.insert(id.clone()) {
                frontier.push(id.clone());
            }
        }

        for _ in 0..hops.clamp(1, 2) {
            if frontier.is_empty() || visited.len() >= max_units {
                break;
            }
            let placeholders = vec!["?"; frontier.len()].join(", ");
            let sql = format!(
                "SELECT DISTINCT source_id, target_id FROM edges
                 WHERE source_id IN ({placeholders}) OR target_id IN ({placeholders})"
            );
            let mut params_vec: Vec<SqlValue> = Vec::with_capacity(frontier.len() * 2);
            for id in &frontier {
                params_vec.push(SqlValue::Text(id.clone()));
            }
            for id in &frontier {
                params_vec.push(SqlValue::Text(id.clone()));
            }
            let mut stmt = self.conn.prepare(&sql)?;
            let pairs = stmt
                .query_map(rusqlite::params_from_iter(params_vec.iter()), |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;

            let mut next_frontier = Vec::new();
            for (src, tgt) in pairs {
                for candidate in [src, tgt] {
                    if visited.len() >= max_units {
                        break;
                    }
                    if visited.insert(candidate.clone()) {
                        next_frontier.push(candidate);
                    }
                }
            }
            frontier = next_frontier;
        }

        if visited.is_empty() {
            return Ok(GraphSnapshot {
                units: Vec::new(),
                edges: Vec::new(),
            });
        }

        let ids: Vec<String> = visited.into_iter().collect();
        let placeholders = vec!["?"; ids.len()].join(", ");
        let unit_sql = format!(
            "SELECT id, content_hash, kind, title, body, status, domain, tags_json, scope,
                    assumptions_json, forbids_json, criticism_severity, measurements_json,
                    artifacts_json, sources_json, metadata_json, author, author_kind, version, created_at, updated_at
             FROM units WHERE id IN ({placeholders}) ORDER BY created_at ASC, id ASC"
        );
        let unit_params: Vec<SqlValue> = ids.iter().cloned().map(SqlValue::Text).collect();
        let mut unit_stmt = self.conn.prepare(&unit_sql)?;
        let units = unit_stmt
            .query_map(rusqlite::params_from_iter(unit_params.iter()), Self::row_to_unit)?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let edge_sql = format!(
            "SELECT id, content_hash, source_id, target_id, kind, rationale, weight, author, author_kind, created_at
             FROM edges
             WHERE source_id IN ({placeholders}) AND target_id IN ({placeholders})
             ORDER BY created_at ASC, id ASC"
        );
        let mut edge_params: Vec<SqlValue> = Vec::with_capacity(ids.len() * 2);
        for id in &ids {
            edge_params.push(SqlValue::Text(id.clone()));
        }
        for id in &ids {
            edge_params.push(SqlValue::Text(id.clone()));
        }
        let mut edge_stmt = self.conn.prepare(&edge_sql)?;
        let edges = edge_stmt
            .query_map(rusqlite::params_from_iter(edge_params.iter()), Self::row_to_edge)?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        Ok(GraphSnapshot { units, edges })
    }

    /// Compile a category-free dynamic brief around a search query or focal unit's 1–2 hop subgraph.
    pub fn brief(
        &self,
        query: Option<&str>,
        unit_id: Option<&str>,
        hops: usize,
    ) -> Result<TopicBrief> {
        let clean_unit = unit_id.map(str::trim).filter(|s| !s.is_empty());
        let clean_query = query.map(str::trim).filter(|s| !s.is_empty());

        let (seed_ids, label, focus): (Vec<String>, String, Option<&str>) =
            if let Some(uid) = clean_unit {
                let Some(u) = self.get_unit(uid)? else {
                    return Ok(build_topic_brief(
                        &GraphSnapshot::default(),
                        &[],
                        uid,
                        None,
                    ));
                };
                (vec![u.id.clone()], u.title.clone(), Some(uid))
            } else if let Some(q) = clean_query {
                let matched = self.query(&QueryFilter {
                    kind: None,
                    status: None,
                    domain: None,
                    search: Some(q.to_string()),
                    limit: Some(12),
                    offset: None,
                })?;
                let seeds: Vec<String> = matched.units.into_iter().map(|u| u.id).collect();
                if seeds.is_empty() {
                    return Ok(build_topic_brief(&GraphSnapshot::default(), &[], q, None));
                }
                (seeds, q.to_string(), None)
            } else {
                return Ok(build_topic_brief(
                    &GraphSnapshot::default(),
                    &[],
                    "Knowledge Frontier",
                    None,
                ));
            };

        let subgraph = self.load_neighborhood(&seed_ids, hops.clamp(1, 2), 80)?;
        Ok(build_topic_brief(&subgraph, &seed_ids, &label, focus))
    }

    fn normalize_source_id(raw: &str) -> String {
        let mut s = raw.trim().to_ascii_lowercase();
        for prefix in [
            "https://arxiv.org/abs/",
            "http://arxiv.org/abs/",
            "https://arxiv.org/pdf/",
            "http://arxiv.org/pdf/",
            "https://doi.org/",
            "http://doi.org/",
            "https://dx.doi.org/",
            "http://dx.doi.org/",
            "arxiv:",
            "doi:",
            "zenodo:",
            "github:",
        ] {
            if let Some(rest) = s.strip_prefix(prefix) {
                s = rest.to_string();
            }
        }
        if let Some(rest) = s.strip_suffix(".pdf") {
            s = rest.to_string();
        }
        let s = s.trim_end_matches('/').trim().to_string();
        // Strip arXiv version suffix like 2307.12008v2 -> 2307.12008
        if let Some(pos) = s.rfind('v') {
            let base = &s[..pos];
            let ver = &s[pos + 1..];
            if !ver.is_empty()
                && ver.chars().all(|c| c.is_ascii_digit())
                && base.contains('.')
                && base
                    .chars()
                    .all(|c| c.is_ascii_digit() || c == '.')
            {
                return base.to_string();
            }
        }
        s
    }

    /// Look up all units citing an external paper/source (arXiv ID, DOI, URL) and compile a live brief.
    pub fn lookup_source(&self, raw_id: &str, hops: usize) -> Result<TopicBrief> {
        let norm = Self::normalize_source_id(raw_id);
        if norm.is_empty() {
            return Ok(build_topic_brief(
                &GraphSnapshot::default(),
                &[],
                "Source Lookup",
                None,
            ));
        }

        let mut stmt = self
            .conn
            .prepare("SELECT id, sources_json FROM units WHERE sources_json != '[]'")?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut seed_ids = Vec::new();
        let mut matched_label: Option<String> = None;

        for (unit_id, sources_json) in rows {
            let sources: Vec<SourceRef> = serde_json::from_str(&sources_json).unwrap_or_default();
            let hit = sources.iter().find(|s| {
                let s_norm = Self::normalize_source_id(&s.id);
                let combined = format!("{}:{}", s.scheme.to_ascii_lowercase(), s_norm);
                s_norm == norm
                    || combined == raw_id.trim().to_ascii_lowercase()
                    || s.id.eq_ignore_ascii_case(raw_id.trim())
                    || (norm.len() >= 6 && s_norm.contains(&norm))
            });
            if let Some(src) = hit {
                seed_ids.push(unit_id);
                if matched_label.is_none() {
                    matched_label = Some(format!("{}:{}", src.scheme, src.id));
                }
            }
        }

        let label = matched_label.unwrap_or_else(|| raw_id.trim().to_string());
        if seed_ids.is_empty() {
            return Ok(build_topic_brief(&GraphSnapshot::default(), &[], &label, None));
        }
        let subgraph = self.load_neighborhood(&seed_ids, hops.clamp(1, 2), 80)?;
        Ok(build_topic_brief(&subgraph, &seed_ids, &label, None))
    }

    pub fn frontier(&self, limit: usize) -> Result<FrontierSnapshot> {
        let snap = self.snapshot()?;
        let cap = limit.clamp(1, 50);
        let recent_commits = self.list_commits(cap)?;
        let total_commits: usize =
            self.conn
                .query_row("SELECT COUNT(*) FROM commits", [], |r| r.get(0))?;
        Ok(build_frontier(&snap, recent_commits, total_commits, cap))
    }

    pub fn dossier(&self, domain: &str) -> Result<DomainDossier> {
        let snap = self.snapshot()?;
        Ok(build_domain_dossier(&snap, domain))
    }

    /// Export chronological commits and current graph state for federated sync.
    pub fn export_bundle(&self, since_commit: Option<&str>) -> Result<SyncBundle> {
        let mut all_commits = self.list_commits(10_000)?;
        all_commits.reverse(); // chronological order

        let commits = if let Some(anchor) = since_commit {
            if let Some(pos) = all_commits.iter().position(|c| c.id == anchor) {
                all_commits[pos + 1..].to_vec()
            } else {
                all_commits
            }
        } else {
            all_commits
        };

        let snap = self.snapshot()?;
        Ok(SyncBundle {
            commits,
            units: snap.units,
            edges: snap.edges,
        })
    }

    /// Verify BLAKE3 hashes and ML-DSA-65 signatures of incoming commits and replay idempotently.
    pub fn import_bundle(&mut self, bundle: &SyncBundle) -> Result<SyncImportReport> {
        let mut imported_commits = 0usize;
        let mut skipped_commits = 0usize;

        for commit in &bundle.commits {
            let exists: Option<String> = self
                .conn
                .query_row("SELECT id FROM commits WHERE id = ?1", params![commit.id], |r| {
                    r.get(0)
                })
                .optional()?;
            if exists.is_some() {
                skipped_commits += 1;
                continue;
            }

            let recomputed = hash_commit_payload(commit);
            if recomputed != commit.id {
                return Err(StoreError::Corrupted(format!(
                    "Incoming commit {} failed BLAKE3 hash check (recomputed {})",
                    commit.id, recomputed
                )));
            }
            if let Some(sig) = &commit.signature {
                let ok = verify_digest_signature(&commit.id, sig).map_err(StoreError::Crypto)?;
                if !ok {
                    return Err(StoreError::Crypto(format!(
                        "Incoming commit {} failed ML-DSA-65 post-quantum signature check",
                        commit.id
                    )));
                }
            }

            let snap = self.snapshot()?;
            let mut commit_to_apply = commit.clone();
            // Record current local HEAD as an additional merge parent if diverging
            if let Some(local_head) = self.head()? {
                if !commit_to_apply.parents.contains(&local_head)
                    && !commit_to_apply.parents.is_empty()
                {
                    commit_to_apply.parents.push(local_head);
                }
            }
            // Note: keep original commit id/signature intact on disk if exact replay
            self.apply_verified_commit(commit, &snap.units)?;
            imported_commits += 1;
        }

        Ok(SyncImportReport {
            ok: true,
            imported_commits,
            skipped_commits,
            new_head: self.head()?,
        })
    }

    pub fn verify_integrity(&self) -> Result<IntegrityReport> {
        let head = self.head()?;
        let mut errors = Vec::new();
        let mut commits_verified = 0usize;
        let mut signatures_verified = 0usize;
        let mut objects_verified = 0usize;
        let mut visited_commits = BTreeSet::new();

        // BFS across the full multi-parent Merkle DAG from HEAD
        let mut queue = VecDeque::new();
        if let Some(h) = &head {
            queue.push_back(h.clone());
        }

        while let Some(commit_hash) = queue.pop_front() {
            if !visited_commits.insert(commit_hash.clone()) {
                continue;
            }
            match self.read_object(&commit_hash) {
                Ok(StoredObject::Commit(commit)) => {
                    let recomputed = hash_commit_payload(&commit);
                    if recomputed != commit_hash || commit.id != commit_hash {
                        errors.push(format!(
                            "Commit tamper detected: stored {commit_hash}, recomputed {recomputed}"
                        ));
                    } else {
                        commits_verified += 1;
                        objects_verified += 1;
                    }

                    if let Some(sig) = &commit.signature {
                        match verify_digest_signature(&commit.id, sig) {
                            Ok(true) => signatures_verified += 1,
                            Ok(false) => errors.push(format!(
                                "Post-quantum ML-DSA-65 signature invalid on commit {commit_hash}"
                            )),
                            Err(e) => errors.push(format!(
                                "Signature verification error on commit {commit_hash}: {e}"
                            )),
                        }
                    }

                    let db_msg: Option<String> = self
                        .conn
                        .query_row(
                            "SELECT message FROM commits WHERE id = ?1",
                            params![commit_hash],
                            |r| r.get(0),
                        )
                        .optional()?;
                    if db_msg.as_deref() != Some(commit.message.as_str()) {
                        errors.push(format!(
                            "SQLite commit index mismatch for commit {commit_hash}"
                        ));
                    }

                    for p in &commit.parents {
                        if !visited_commits.contains(p) {
                            queue.push_back(p.clone());
                        }
                    }
                }
                Ok(_) => errors.push(format!("Object {commit_hash} is not a Commit")),
                Err(e) => errors.push(format!("Missing or unreadable commit {commit_hash}: {e}")),
            }
        }

        let snap = self.snapshot()?;
        for unit in &snap.units {
            let expected = hash_unit_payload(unit);
            if expected != unit.content_hash {
                errors.push(format!(
                    "Unit {} SQLite hash mismatch: {} != {}",
                    unit.id, unit.content_hash, expected
                ));
                continue;
            }
            match self.read_object(&unit.content_hash) {
                Ok(StoredObject::Unit(obj_unit)) => {
                    if hash_unit_payload(&obj_unit) != unit.content_hash {
                        errors.push(format!(
                            "Unit object tamper detected for {} ({})",
                            unit.id, unit.content_hash
                        ));
                    } else {
                        objects_verified += 1;
                    }
                }
                Ok(_) => errors.push(format!("Object {} is not a Unit", unit.content_hash)),
                Err(e) => errors.push(format!(
                    "Missing or unreadable unit object {} ({}): {}",
                    unit.id, unit.content_hash, e
                )),
            }
        }

        for edge in &snap.edges {
            let expected = hash_edge_payload(edge);
            if expected != edge.content_hash {
                errors.push(format!(
                    "Edge {} SQLite hash mismatch: {} != {}",
                    edge.id, edge.content_hash, expected
                ));
                continue;
            }
            match self.read_object(&edge.content_hash) {
                Ok(StoredObject::Edge(obj_edge)) => {
                    if hash_edge_payload(&obj_edge) != edge.content_hash {
                        errors.push(format!(
                            "Edge object tamper detected for {} ({})",
                            edge.id, edge.content_hash
                        ));
                    } else {
                        objects_verified += 1;
                    }
                }
                Ok(_) => errors.push(format!("Object {} is not an Edge", edge.content_hash)),
                Err(e) => errors.push(format!(
                    "Missing or unreadable edge object {} ({}): {}",
                    edge.id, edge.content_hash, e
                )),
            }
        }

        Ok(IntegrityReport {
            ok: errors.is_empty(),
            head,
            commits_verified,
            signatures_verified,
            objects_verified,
            errors,
        })
    }
}

#[cfg(test)]
mod tests;

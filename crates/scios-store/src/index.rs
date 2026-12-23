//! The SQLite index. Everything here can be thrown away and rebuilt from the
//! signed commits; nothing here is authoritative.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

use rusqlite::{params, Connection, OptionalExtension, Row};
use scios_core::argument::format_measurement;
use scios_core::text::{abbreviations, fold, words};
use scios_core::{
    apply, normalize_name, parse_payload, quantity_names, references, scale_of, slug_of, trusted_keys, Candidates,
    Changes, CommitPayload, DiffOp, Edge, Graph, Profile, RuleViolation, Unit, INFLUENCE_RADIUS,
};
use serde::de::DeserializeOwned;

use crate::{NodeConfig, Result, StoreError};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS commits (
    seq INTEGER PRIMARY KEY,
    id TEXT UNIQUE NOT NULL,
    payload TEXT NOT NULL,
    signature TEXT NOT NULL,
    author TEXT NOT NULL,
    author_key TEXT NOT NULL,
    author_kind TEXT NOT NULL,
    created_at TEXT NOT NULL,
    received_at TEXT NOT NULL,
    not_applied TEXT
);
CREATE INDEX IF NOT EXISTS commits_author ON commits(author_key);
CREATE TABLE IF NOT EXISTS heads (id TEXT PRIMARY KEY);

CREATE TABLE IF NOT EXISTS units (
    rid INTEGER PRIMARY KEY,
    id TEXT UNIQUE NOT NULL,
    slug TEXT NOT NULL,
    kind TEXT NOT NULL,
    status TEXT NOT NULL,
    evidence TEXT NOT NULL,
    domain TEXT NOT NULL,
    author_key TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    data TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS units_slug ON units(slug);
CREATE INDEX IF NOT EXISTS units_kind ON units(kind, status);
CREATE INDEX IF NOT EXISTS units_evidence ON units(evidence);
CREATE INDEX IF NOT EXISTS units_domain ON units(domain COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS units_author ON units(author_key);
CREATE INDEX IF NOT EXISTS units_updated ON units(updated_at);

CREATE TABLE IF NOT EXISTS versions (
    unit_id TEXT NOT NULL,
    version INTEGER NOT NULL,
    commit_id TEXT NOT NULL,
    data TEXT NOT NULL,
    PRIMARY KEY (unit_id, version)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS edges (
    id TEXT PRIMARY KEY,
    slug TEXT NOT NULL,
    source_id TEXT NOT NULL,
    target_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    author_key TEXT NOT NULL,
    created_at TEXT NOT NULL,
    data TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS edges_slug ON edges(slug);
CREATE INDEX IF NOT EXISTS edges_source ON edges(source_id, kind);
CREATE INDEX IF NOT EXISTS edges_target ON edges(target_id, kind);

CREATE TABLE IF NOT EXISTS unit_tags (tag TEXT NOT NULL, unit_id TEXT NOT NULL, PRIMARY KEY (tag, unit_id)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS unit_tags_unit ON unit_tags(unit_id);
CREATE TABLE IF NOT EXISTS unit_sources (source TEXT NOT NULL, unit_id TEXT NOT NULL, PRIMARY KEY (source, unit_id)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS unit_sources_unit ON unit_sources(unit_id);

CREATE TABLE IF NOT EXISTS citations (unit_id TEXT NOT NULL, argument_id TEXT NOT NULL, PRIMARY KEY (unit_id, argument_id)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS citations_argument ON citations(argument_id);

CREATE TABLE IF NOT EXISTS profiles (key_id TEXT PRIMARY KEY, data TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS vouches (
    from_key TEXT NOT NULL, to_key TEXT NOT NULL, statement TEXT NOT NULL,
    PRIMARY KEY (from_key, to_key)
);

-- Stemmed, so percolating finds percolation.
CREATE VIRTUAL TABLE IF NOT EXISTS units_fts USING fts5(
    title, body, domain, tags, scope, sources, quantities, tokenize = 'porter unicode61'
);
-- Every word as written, to complete and correct what people type.
CREATE TABLE IF NOT EXISTS words (word TEXT PRIMARY KEY) WITHOUT ROWID;
-- Abbreviations the texts themselves define.
CREATE TABLE IF NOT EXISTS abbreviations (short TEXT NOT NULL, long TEXT NOT NULL, PRIMARY KEY (short, long)) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS quantities (
    id INTEGER PRIMARY KEY,
    unit_id TEXT NOT NULL,
    metric TEXT NOT NULL,
    subject TEXT NOT NULL,
    subject_text TEXT NOT NULL,
    bound TEXT NOT NULL,
    -- As published, and on the scale shared by every unit of its kind.
    value REAL NOT NULL,
    scale TEXT NOT NULL,
    scaled REAL NOT NULL,
    data TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS quantities_unit ON quantities(unit_id);
CREATE INDEX IF NOT EXISTS quantities_metric ON quantities(metric, subject);
CREATE VIRTUAL TABLE IF NOT EXISTS quantities_fts USING fts5(metric, about, tokenize = 'porter unicode61');

-- The names of the quantity each question asks for.
CREATE TABLE IF NOT EXISTS asks (unit_id TEXT NOT NULL, metric TEXT NOT NULL, subject TEXT NOT NULL, PRIMARY KEY (metric, subject, unit_id)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS asks_unit ON asks(unit_id);
";

/// Raise this when the schema, the text folding or the status rules change. An
/// index with another version is thrown away and rebuilt from the commits.
pub const INDEX_VERSION: i64 = 2;

const DERIVED_TABLES: &[&str] = &[
    "units", "versions", "edges", "unit_tags", "unit_sources", "citations", "profiles", "vouches", "units_fts",
    "words", "abbreviations", "quantities", "quantities_fts", "asks",
];

pub fn json_column<T: DeserializeOwned>(row: &Row, index: usize) -> rusqlite::Result<T> {
    let text: String = row.get(index)?;
    serde_json::from_str(&text).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, Box::new(e))
    })
}

pub fn select_json<T: DeserializeOwned>(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<T>> {
    let mut stmt = conn.prepare_cached(sql)?;
    let rows = stmt.query_map(params, |row| json_column(row, 0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn strings(conn: &Connection, sql: &str, params: impl rusqlite::Params) -> Result<Vec<String>> {
    let mut stmt = conn.prepare_cached(sql)?;
    let rows = stmt.query_map(params, |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// One bound variable however long the list is.
pub fn id_list<'a>(ids: impl IntoIterator<Item = &'a String>) -> String {
    serde_json::to_string(&ids.into_iter().collect::<Vec<_>>()).expect("strings serialise")
}

pub fn units_by_id<'a>(conn: &Connection, ids: impl IntoIterator<Item = &'a String>) -> Result<Vec<Unit>> {
    select_json(
        conn,
        "SELECT data FROM units WHERE id IN (SELECT value FROM json_each(?1)) ORDER BY created_at, id",
        [id_list(ids)],
    )
}

pub fn heads(conn: &Connection) -> Result<Vec<String>> {
    strings(conn, "SELECT id FROM heads ORDER BY id", [])
}

/// Existing IDs for each reference in a proposal, by exact ID or short name.
pub fn candidates(conn: &Connection, table: &str, refs: &BTreeSet<String>) -> Result<Candidates> {
    let mut out = Candidates::new();
    for raw in refs {
        let mut found = strings(conn, &format!("SELECT id FROM {table} WHERE id = ?1"), [raw])?;
        if found.is_empty() {
            found = strings(conn, &format!("SELECT id FROM {table} WHERE slug = ?1 ORDER BY id LIMIT 20"), [raw])?;
        }
        if !found.is_empty() {
            out.insert(raw.clone(), found);
        }
    }
    Ok(out)
}

/// The units and links an operation list touches, for `apply`.
pub fn load_context(
    conn: &Connection,
    operations: &[DiffOp],
) -> Result<(BTreeMap<String, Unit>, BTreeMap<String, Edge>)> {
    let (unit_ids, edge_ids) = references(operations);
    let mut units = units_by_id(conn, &unit_ids)?;
    // Editing an argument re-pins what it already cites.
    let cited: BTreeSet<String> = units
        .iter()
        .flat_map(|u| u.cited_versions.keys().cloned())
        .filter(|id| !unit_ids.contains(id))
        .collect();
    units.extend(units_by_id(conn, &cited)?);
    let edges: Vec<Edge> = select_json(
        conn,
        "SELECT data FROM edges WHERE id IN (SELECT value FROM json_each(?1))",
        [id_list(&edge_ids)],
    )?;
    Ok((
        units.into_iter().map(|u| (u.id.clone(), u)).collect(),
        edges.into_iter().map(|e| (e.id.clone(), e)).collect(),
    ))
}

pub fn normalize_source(raw: &str) -> String {
    let mut s = raw.trim().to_ascii_lowercase();
    for prefix in ["https://", "http://", "www.", "arxiv.org/abs/", "arxiv.org/pdf/", "dx.doi.org/", "doi.org/", "arxiv:", "doi:"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.to_string();
        }
    }
    let s = s.trim_end_matches('/').trim_end_matches(".pdf");
    // 2307.12008v2 and 2307.12008 are the same paper.
    if let Some((base, version)) = s.rsplit_once('v') {
        let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
        let is_arxiv = base.split_once('.').is_some_and(|(a, b)| digits(a) && digits(b))
            || base.split_once('/').is_some_and(|(a, b)| !a.contains('.') && b.len() == 7 && digits(b));
        if is_arxiv && digits(version) {
            return base.to_string();
        }
    }
    s.to_string()
}

fn write_unit(conn: &Connection, unit: &Unit) -> Result<()> {
    conn.prepare_cached(
        "INSERT INTO units (id, slug, kind, status, evidence, domain, author_key, created_at, updated_at, data)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(id) DO UPDATE SET status = excluded.status, evidence = excluded.evidence,
            domain = excluded.domain, updated_at = excluded.updated_at, data = excluded.data",
    )?
    .execute(params![
        unit.id,
        slug_of(&unit.id),
        unit.kind.as_str(),
        unit.status.as_str(),
        unit.evidence.as_str(),
        unit.domain,
        unit.author_key,
        unit.created_at,
        unit.updated_at,
        serde_json::to_string(unit)?,
    ])?;
    Ok(())
}

fn index_text(conn: &Connection, unit: &Unit) -> Result<()> {
    let rid: i64 = conn
        .prepare_cached("SELECT rid FROM units WHERE id = ?1")?
        .query_row([&unit.id], |r| r.get(0))?;
    for sql in [
        "DELETE FROM unit_tags WHERE unit_id = ?1",
        "DELETE FROM unit_sources WHERE unit_id = ?1",
        "DELETE FROM citations WHERE argument_id = ?1",
        "DELETE FROM quantities_fts WHERE rowid IN (SELECT id FROM quantities WHERE unit_id = ?1)",
        "DELETE FROM quantities WHERE unit_id = ?1",
        "DELETE FROM asks WHERE unit_id = ?1",
    ] {
        conn.prepare_cached(sql)?.execute([&unit.id])?;
    }
    for tag in &unit.tags {
        conn.prepare_cached("INSERT OR IGNORE INTO unit_tags (tag, unit_id) VALUES (?1, ?2)")?
            .execute([tag, &unit.id])?;
    }
    for source in &unit.sources {
        conn.prepare_cached("INSERT OR IGNORE INTO unit_sources (source, unit_id) VALUES (?1, ?2)")?
            .execute([&normalize_source(&source.id), &unit.id])?;
    }
    for cited in unit.cited_versions.keys() {
        conn.prepare_cached("INSERT INTO citations (unit_id, argument_id) VALUES (?1, ?2)")?
            .execute([cited, &unit.id])?;
    }
    let about = fold(&[&unit.title, unit.scope.as_deref().unwrap_or(""), &unit.domain].join(" "));
    for m in &unit.measurements {
        let subject = m.subject.as_deref().unwrap_or("");
        let (scale, by) = scale_of(&m.unit);
        conn.prepare_cached(
            "INSERT INTO quantities (unit_id, metric, subject, subject_text, bound, value, scale, scaled, data)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?
        .execute(params![
            unit.id,
            normalize_name(&m.metric),
            normalize_name(subject),
            subject,
            m.bound.as_str(),
            m.value,
            scale,
            m.value * by.scale + by.offset,
            serde_json::to_string(m)?,
        ])?;
        conn.prepare_cached("INSERT INTO quantities_fts (rowid, metric, about) VALUES (?1, ?2, ?3)")?.execute(params![
            conn.last_insert_rowid(),
            fold(&spaced(&m.metric)),
            format!("{} {about}", fold(&spaced(subject))),
        ])?;
    }
    if let Some(q) = &unit.asks {
        for name in quantity_names(unit) {
            conn.prepare_cached("INSERT OR IGNORE INTO asks (unit_id, metric, subject) VALUES (?1, ?2, ?3)")?
                .execute(params![unit.id, name, normalize_name(&q.subject)])?;
        }
    }

    let join = |parts: Vec<&str>| parts.join("\n");
    let title = join(std::iter::once(unit.title.as_str()).chain(unit.also_called.iter().map(String::as_str)).collect());
    let body = join(
        std::iter::once(unit.body.as_str())
            .chain(unit.sections.iter().flat_map(|s| [s.heading.as_str(), s.text.as_str()]))
            .chain(unit.forbids.iter().chain(&unit.assumptions).map(String::as_str))
            .collect(),
    );
    let sources = join(
        unit.sources
            .iter()
            .flat_map(|s| [s.scheme.as_str(), s.id.as_str(), s.title.as_deref().unwrap_or(""), s.quote.as_deref().unwrap_or("")])
            .chain(unit.credits.iter().map(|c| c.name.as_str()))
            .collect(),
    );
    let mut quantities: Vec<String> = unit
        .measurements
        .iter()
        .flat_map(|m| {
            // As shown and as entered, so both "67.40" and "67.4" are found.
            let names = m.parameters.iter().map(|p| spaced(&p.name));
            [format_measurement(m), m.value.to_string(), m.subject.clone().unwrap_or_default(), m.conditions.clone().unwrap_or_default()]
                .into_iter()
                .chain(names)
        })
        .collect();
    quantities.extend(unit.asks.iter().flat_map(|q| [spaced(&q.metric), q.subject.clone()]));
    let tags = join(unit.tags.iter().map(String::as_str).collect());
    let columns = [
        &title, &body, &unit.domain, &tags, unit.scope.as_deref().unwrap_or(""), &sources, &quantities.join("\n"),
    ]
    .map(fold);

    for (short, long) in abbreviations(&body).into_iter().chain(abbreviations(&title)).chain(abbreviations(&sources)) {
        conn.prepare_cached("INSERT OR IGNORE INTO abbreviations (short, long) VALUES (?1, ?2)")?.execute([short, long])?;
    }
    let vocabulary: BTreeSet<&str> = columns
        .iter()
        .flat_map(|c| words(c))
        .filter(|w| w.len() >= 3 && !w.starts_with(|c: char| c.is_ascii_digit()))
        .collect();
    for word in vocabulary {
        conn.prepare_cached("INSERT OR IGNORE INTO words (word) VALUES (?1)")?.execute([word])?;
    }
    conn.prepare_cached("DELETE FROM units_fts WHERE rowid = ?1")?.execute([rid])?;
    let [title, body, domain, tags, scope, sources, quantities] = columns;
    conn.prepare_cached(
        "INSERT INTO units_fts (rowid, title, body, domain, tags, scope, sources, quantities)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?
    .execute(params![rid, title, body, domain, tags, scope, sources, quantities])?;
    Ok(())
}

/// `critical_temperature` as words.
fn spaced(name: &str) -> String {
    name.replace('_', " ")
}

/// Which statuses a commit can have changed.
#[derive(Default)]
pub struct Touched {
    pub units: BTreeSet<String>,
    /// Identities changed, which can affect independence anywhere.
    pub everything: bool,
}

pub fn write_changes(
    conn: &Connection,
    commit_id: &str,
    payload: &CommitPayload,
    changes: &Changes,
    touched: &mut Touched,
) -> Result<()> {
    for unit in changes.units.values() {
        write_unit(conn, unit)?;
        index_text(conn, unit)?;
        // Several edits in one commit are one version bump each; keep the last.
        conn.prepare_cached(
            "INSERT OR REPLACE INTO versions (unit_id, version, commit_id, data) VALUES (?1, ?2, ?3, ?4)",
        )?
        .execute(params![unit.id, unit.version as i64, commit_id, serde_json::to_string(unit)?])?;
        touched.units.insert(unit.id.clone());
    }
    for edge in changes.added_edges.values() {
        conn.prepare_cached(
            "INSERT INTO edges (id, slug, source_id, target_id, kind, author_key, created_at, data)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?
        .execute(params![
            edge.id,
            slug_of(&edge.id),
            edge.source_id,
            edge.target_id,
            edge.kind.as_str(),
            edge.author_key,
            edge.created_at,
            serde_json::to_string(edge)?,
        ])?;
        touched.units.extend([edge.source_id.clone(), edge.target_id.clone()]);
    }
    for id in &changes.removed_edges {
        let ends = conn
            .prepare_cached("DELETE FROM edges WHERE id = ?1 RETURNING source_id, target_id")?
            .query_row([id], |r| Ok([r.get::<_, String>(0)?, r.get(1)?]))
            .optional()?;
        touched.units.extend(ends.into_iter().flatten());
    }
    if let Some(profile) = &changes.profile {
        conn.execute(
            "INSERT OR REPLACE INTO profiles (key_id, data) VALUES (?1, ?2)",
            params![payload.author_key, serde_json::to_string(profile)?],
        )?;
        touched.everything = true;
    }
    for (key, statement) in &changes.vouches {
        conn.execute(
            "INSERT OR REPLACE INTO vouches (from_key, to_key, statement) VALUES (?1, ?2, ?3)",
            params![payload.author_key, key, statement],
        )?;
        touched.everything = true;
    }
    for key in &changes.revoked {
        conn.execute(
            "DELETE FROM vouches WHERE from_key = ?1 AND to_key = ?2",
            params![payload.author_key, key],
        )?;
        touched.everything = true;
    }
    Ok(())
}

/// Apply one logged commit. A commit that breaks a rule stays in the log, marked
/// with the reason, and has no effect.
pub fn replay_commit(conn: &Connection, id: &str, payload: &str, touched: &mut Touched) -> Result<Option<String>> {
    let outcome = match parse_payload(payload) {
        Err(errors) => Err(errors),
        Ok(payload) => {
            let (units, edges) = load_context(conn, &payload.operations)?;
            apply(&payload, &units, &edges).map(|changes| (payload, changes))
        }
    };
    let reason = match outcome {
        Ok((payload, changes)) => {
            write_changes(conn, id, &payload, &changes, touched)?;
            None
        }
        Err(errors) => Some(describe(&errors)),
    };
    conn.prepare_cached("UPDATE commits SET not_applied = ?2 WHERE id = ?1")?
        .execute(params![id, reason])?;
    Ok(reason)
}

pub fn describe(errors: &[RuleViolation]) -> String {
    errors
        .iter()
        .map(|e| format!("{}: {}", e.rule_id, e.message))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Recompute the whole graph from the log.
///
/// Commits run parents first, and otherwise by (timestamp, ID). That order
/// depends only on the set of commits, so nodes holding the same commits always
/// agree, whatever order they received them in.
pub fn replay_all(conn: &Connection, config: &NodeConfig) -> Result<()> {
    for table in DERIVED_TABLES {
        conn.execute(&format!("DELETE FROM {table}"), [])?;
    }
    let mut waiting: BTreeMap<String, (usize, String, String)> = BTreeMap::new();
    let mut children: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut ready = BinaryHeap::new();
    {
        let mut stmt = conn.prepare("SELECT id, created_at, payload FROM commits")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let (id, created_at, payload): (String, String, String) = (row.get(0)?, row.get(1)?, row.get(2)?);
            let parents = parents_of(&payload)?;
            for parent in &parents {
                children.entry(parent.clone()).or_default().push(id.clone());
            }
            if parents.is_empty() {
                ready.push(Reverse((created_at.clone(), id.clone())));
            }
            waiting.insert(id, (parents.len(), created_at, payload));
        }
    }
    let mut touched = Touched::default();
    let mut applied = 0usize;
    while let Some(Reverse((_, id))) = ready.pop() {
        replay_commit(conn, &id, &waiting[&id].2, &mut touched)?;
        applied += 1;
        for child in children.remove(&id).unwrap_or_default() {
            let entry = waiting.get_mut(&child).expect("children are logged commits");
            entry.0 -= 1;
            if entry.0 == 0 {
                ready.push(Reverse((entry.1.clone(), child)));
            }
        }
    }
    if applied != waiting.len() {
        return Err(StoreError::Corrupted(format!(
            "{} commit(s) refer to parents that are missing",
            waiting.len() - applied
        )));
    }
    touched.everything = true;
    derive(conn, config, &touched)
}

pub fn parents_of(payload: &str) -> Result<BTreeSet<String>> {
    #[derive(serde::Deserialize)]
    struct Parents {
        parents: BTreeSet<String>,
    }
    Ok(serde_json::from_str::<Parents>(payload)?.parents)
}

/// Recompute status for everything a change can have reached.
pub fn derive(conn: &Connection, config: &NodeConfig, touched: &Touched) -> Result<()> {
    let (units, edges, targets) = if touched.everything {
        let units: Vec<Unit> = select_json(conn, "SELECT data FROM units", [])?;
        let edges: Vec<Edge> = select_json(conn, "SELECT data FROM edges ORDER BY id", [])?;
        let ids = units.iter().map(|u| u.id.clone()).collect();
        (units, edges, ids)
    } else {
        // Influence flows from a link's source to its target, except that a
        // criticism also looks at what it criticises.
        let targets = walk(conn, &touched.units, INFLUENCE_RADIUS, true)?;
        let context = walk(conn, &targets, INFLUENCE_RADIUS, false)?;
        let units = units_by_id(conn, &context)?;
        let edges = select_json(
            conn,
            "SELECT data FROM edges WHERE target_id IN (SELECT value FROM json_each(?1)) ORDER BY id",
            [id_list(&context)],
        )?;
        (units, edges, targets)
    };
    let profiles = load_profiles(conn)?;
    let trusted = load_trusted(conn, config)?;
    let graph = Graph::new(&units, &edges, &profiles, trusted.as_ref());
    for unit in units.iter().filter(|u| targets.contains(&u.id)) {
        let Some(d) = graph.derive(&unit.id) else { continue };
        if d.status != unit.status || d.evidence != unit.evidence || d.trust != unit.trust {
            let mut unit = unit.clone();
            (unit.status, unit.evidence, unit.trust) = (d.status, d.evidence, d.trust);
            write_unit(conn, &unit)?;
        }
    }
    Ok(())
}

fn walk(conn: &Connection, start: &BTreeSet<String>, hops: usize, forward: bool) -> Result<BTreeSet<String>> {
    let along = if forward {
        "SELECT target_id FROM edges WHERE source_id IN (SELECT value FROM json_each(?1))
            AND kind NOT IN ('depends_on', 'relates_to')
         UNION SELECT source_id FROM edges WHERE target_id IN (SELECT value FROM json_each(?1)) AND kind = 'challenges'"
    } else {
        "SELECT source_id FROM edges WHERE target_id IN (SELECT value FROM json_each(?1))
            AND kind NOT IN ('depends_on', 'relates_to')
         UNION SELECT target_id FROM edges WHERE source_id IN (SELECT value FROM json_each(?1)) AND kind = 'challenges'"
    };
    let mut seen = start.clone();
    let mut frontier: Vec<String> = start.iter().cloned().collect();
    for _ in 0..hops {
        if frontier.is_empty() {
            break;
        }
        let next = strings(conn, along, [id_list(&frontier)])?;
        frontier = next.into_iter().filter(|id| seen.insert(id.clone())).collect();
    }
    Ok(seen)
}

pub fn load_profiles(conn: &Connection) -> Result<BTreeMap<String, Profile>> {
    let mut stmt = conn.prepare_cached("SELECT data, key_id FROM profiles")?;
    let rows = stmt.query_map([], |r| Ok((r.get(1)?, json_column(r, 0)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn load_trusted(conn: &Connection, config: &NodeConfig) -> Result<Option<BTreeSet<String>>> {
    let mut stmt = conn.prepare_cached("SELECT from_key, to_key FROM vouches")?;
    let vouches = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<(String, String)>>>()?;
    Ok(trusted_keys(&config.trust_roots, &vouches, config.vouch_hops))
}

//! Read-only questions about the graph.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{params, params_from_iter, types::Value as SqlValue, OptionalExtension};
use scios_core::{
    build_domain_dossier, build_frontier, build_topic_brief, compute_explanatory_stats, detect_conflicts,
    detect_problem_situations, epistemic_rules, parse_payload, render_argument, slug_of, ArgumentView, AuthorKind,
    CommitView, DomainDossier, Edge, EdgeKind, EvidenceLevel, ExplanatoryStats, FrontierSnapshot, GraphSnapshot,
    MeasurementConflict, Origin, ProblemSituation, Profile, RuleDefinition, SignedCommit, TagCount, TopicBrief, Unit, UnitKind,
    UnitStatus,
};
use serde::{Deserialize, Serialize};

use crate::index::{self, id_list, select_json, strings, units_by_id};
use crate::{normalize_source, Result, ScienceStore, StoreError};

const DEFAULT_LIMIT: usize = 100;
pub(crate) const MAX_LIMIT: usize = 1000;

/// Best match first. Questions and claims before the work around them: someone
/// searching wants what is known, then who reviewed it.
pub(crate) const RELEVANCE: &str = "bm25(units_fts, 8.0, 1.0, 2.0, 4.0, 1.0, 2.0, 3.0) * CASE u.kind
    WHEN 'problem' THEN 1.5 WHEN 'explanation' THEN 1.2 WHEN 'argument' THEN 1.2 WHEN 'finding' THEN 1.0 ELSE 0.5 END, u.id";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct QueryFilter {
    pub kind: Option<UnitKind>,
    pub status: Option<UnitStatus>,
    pub evidence: Option<EvidenceLevel>,
    pub domain: Option<String>,
    pub tag: Option<String>,
    /// Key ID of the author.
    pub author_key: Option<String>,
    pub search: Option<String>,
    /// Default 100, at most 1000.
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QueryResult {
    pub units: Vec<Unit>,
    /// Links between the returned units.
    pub edges: Vec<Edge>,
    /// How many units match in all, so a truncated answer is visible.
    pub total: usize,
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
    /// Everything that rests on this unit, directly or not.
    pub downstream_dependents: Vec<Unit>,
    /// Arguments that cite it.
    pub cited_by: Vec<Unit>,
    /// The nearest questions it bears on.
    pub questions: Vec<Unit>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnitVersion {
    pub version: u64,
    pub commit_id: String,
    pub message: String,
    pub unit: Unit,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoStatus {
    pub root: String,
    pub version: String,
    pub heads: Vec<String>,
    pub units: usize,
    pub edges: usize,
    pub commits: usize,
    pub contributors: usize,
    /// False until the node chooses trust roots: every key then counts, so
    /// evidence levels are only as good as the people who can write here.
    pub trust_configured: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewRequest {
    pub unit: Unit,
    /// Units and arguments that rely on it.
    pub relied_on_by: usize,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContributorSummary {
    pub key_id: String,
    pub handle: String,
    pub author_kind: AuthorKind,
    #[serde(default)]
    pub profile: Profile,
    /// `None` when this node has no trust roots.
    pub trusted: Option<bool>,
    pub vouched_by: Vec<String>,
    /// Other keys using the same handle. A name proves nothing; the key does.
    pub other_keys_with_handle: Vec<String>,
    pub commits: usize,
    pub first_seen: String,
}

/// What someone contributed, including the work papers don't credit. There is
/// deliberately no total: any single score becomes the thing people optimise.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContributionRecord {
    pub original_units: BTreeMap<String, usize>,
    /// Claims transcribed from the literature. Credit for these belongs to the
    /// papers' authors.
    pub extracted_units: usize,
    pub retracted_by_self: usize,
    pub reproduced_by_others: usize,
    pub reviews_given: usize,
    pub replications_done: usize,
    pub criticisms_made: usize,
    /// Criticisms after which the target was revised or retracted by its author.
    pub criticisms_that_led_to_change: usize,
    /// Different people whose own work builds on theirs.
    pub built_on_by: usize,
    /// Work by others that names this person in its credits.
    pub credited_on: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Contributor {
    #[serde(flatten)]
    pub summary: ContributorSummary,
    pub record: ContributionRecord,
    pub recent_units: Vec<Unit>,
}

impl ScienceStore {
    pub(crate) fn count(&self, sql: &str) -> Result<usize> {
        Ok(self.conn.query_row(sql, [], |r| r.get::<_, i64>(0))? as usize)
    }

    pub fn heads(&self) -> Result<Vec<String>> {
        index::heads(&self.conn)
    }

    pub fn status(&self) -> Result<RepoStatus> {
        Ok(RepoStatus {
            root: self.root().display().to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            heads: self.heads()?,
            units: self.count("SELECT count(*) FROM units")?,
            edges: self.count("SELECT count(*) FROM edges")?,
            commits: self.count("SELECT count(*) FROM commits")?,
            contributors: self.count("SELECT count(DISTINCT author_key) FROM commits")?,
            trust_configured: !self.config().trust_roots.is_empty(),
        })
    }

    pub fn list_rules(&self) -> Vec<RuleDefinition> {
        epistemic_rules()
    }

    /// The whole graph. For analyses that really need all of it.
    pub fn snapshot(&self) -> Result<GraphSnapshot> {
        Ok(GraphSnapshot {
            units: select_json(&self.conn, "SELECT data FROM units ORDER BY created_at, id", [])?,
            edges: select_json(&self.conn, "SELECT data FROM edges ORDER BY created_at, id", [])?,
        })
    }

    pub(crate) fn edges_among(&self, units: &[Unit]) -> Result<Vec<Edge>> {
        select_json(
            &self.conn,
            "SELECT data FROM edges WHERE source_id IN (SELECT value FROM json_each(?1))
               AND target_id IN (SELECT value FROM json_each(?1)) ORDER BY created_at, id",
            [id_list(units.iter().map(|u| &u.id))],
        )
    }

    /// Full ID for an exact ID or an unambiguous short name.
    pub fn resolve_id(&self, raw: &str) -> Result<Option<String>> {
        let found = index::candidates(&self.conn, "units", &BTreeSet::from([raw.to_string()]))?;
        match found.get(raw).map(Vec::as_slice) {
            None | Some([]) => Ok(None),
            Some([id]) => Ok(Some(id.clone())),
            Some(many) => Err(StoreError::Invalid(format!("\"{raw}\" is ambiguous. Use one of: {}", many.join(", ")))),
        }
    }

    pub fn get_unit(&self, raw: &str) -> Result<Option<Unit>> {
        let Some(id) = self.resolve_id(raw)? else { return Ok(None) };
        Ok(units_by_id(&self.conn, [&id])?.pop())
    }

    pub fn query(&self, filter: &QueryFilter) -> Result<QueryResult> {
        let Some(text) = filter.search.as_deref().filter(|s| !s.trim().is_empty()) else {
            let mut result = self.query_with(filter, "")?;
            result.edges = self.edges_among(&result.units)?;
            return Ok(result);
        };
        let terms = self.search_terms(text)?;
        let Some(strict) = terms.all() else { return Ok(QueryResult::default()) };
        let mut result = self.query_with(filter, &strict)?;
        if result.total == 0 {
            result = self.query_with(filter, &terms.any())?;
        }
        result.edges = self.edges_among(&result.units)?;
        Ok(result)
    }

    fn query_with(&self, filter: &QueryFilter, fts: &str) -> Result<QueryResult> {
        let mut clauses: Vec<String> = Vec::new();
        let mut args: Vec<SqlValue> = Vec::new();
        let mut bind = |clause: &str, value: String| {
            args.push(SqlValue::Text(value));
            clauses.push(clause.replace('?', &format!("?{}", args.len())));
        };
        if !fts.is_empty() {
            bind("units_fts MATCH ?", fts.to_string());
        }
        if let Some(k) = filter.kind {
            bind("u.kind = ?", k.as_str().to_string());
        }
        if let Some(s) = filter.status {
            bind("u.status = ?", s.as_str().to_string());
        }
        if let Some(e) = filter.evidence {
            bind("u.evidence = ?", e.as_str().to_string());
        }
        if let Some(d) = filter.domain.as_ref().filter(|d| !d.is_empty() && *d != "all") {
            bind("u.domain = ? COLLATE NOCASE", d.clone());
        }
        if let Some(a) = &filter.author_key {
            bind("u.author_key = ?", a.clone());
        }
        if let Some(t) = &filter.tag {
            bind("u.id IN (SELECT unit_id FROM unit_tags WHERE tag = ?)", t.clone());
        }
        let (from, order) = if fts.is_empty() {
            ("units u", "u.updated_at DESC, u.id")
        } else {
            ("units_fts JOIN units u ON u.rid = units_fts.rowid", RELEVANCE)
        };
        let filter_sql = if clauses.is_empty() { String::new() } else { format!("WHERE {}", clauses.join(" AND ")) };
        let total: i64 = self.conn.query_row(
            &format!("SELECT count(*) FROM {from} {filter_sql}"),
            params_from_iter(args.iter()),
            |r| r.get(0),
        )?;
        let limit = filter.limit.unwrap_or(DEFAULT_LIMIT).min(MAX_LIMIT);
        let units = select_json(
            &self.conn,
            &format!(
                "SELECT u.data FROM {from} {filter_sql} ORDER BY {order} LIMIT {limit} OFFSET {}",
                filter.offset.unwrap_or(0).min(i64::MAX as usize)
            ),
            params_from_iter(args.iter()),
        )?;
        Ok(QueryResult { units, edges: Vec::new(), total: total as usize })
    }

    pub fn get_unit_detail(&self, raw: &str) -> Result<Option<UnitDetail>> {
        let Some(unit) = self.get_unit(raw)? else { return Ok(None) };
        let linked = |edge_end: &str, unit_end: &str| -> Result<Vec<EdgeWithUnit>> {
            let mut stmt = self.conn.prepare_cached(&format!(
                "SELECT e.data, u.data FROM edges e JOIN units u ON u.id = e.{unit_end}
                 WHERE e.{edge_end} = ?1 ORDER BY e.created_at, e.id LIMIT {MAX_LIMIT}"
            ))?;
            let rows = stmt.query_map([&unit.id], |r| {
                Ok(EdgeWithUnit { edge: index::json_column(r, 0)?, unit: index::json_column(r, 1)? })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        };
        let downstream_dependents = select_json(
            &self.conn,
            "WITH RECURSIVE down(id) AS (
                SELECT source_id FROM edges WHERE target_id = ?1 AND kind = 'depends_on'
                UNION SELECT e.source_id FROM edges e JOIN down d ON e.target_id = d.id WHERE e.kind = 'depends_on'
             ) SELECT data FROM units WHERE id IN (SELECT id FROM down) AND id != ?1 ORDER BY created_at, id LIMIT 1000",
            [&unit.id],
        )?;
        let cited_by = select_json(
            &self.conn,
            "SELECT u.data FROM citations c JOIN units u ON u.id = c.argument_id WHERE c.unit_id = ?1 ORDER BY u.created_at, u.id",
            [&unit.id],
        )?;
        let mut questions = BTreeSet::new();
        for id in self.questions_of(std::slice::from_ref(&unit.id))?.into_values().flatten() {
            questions.insert(self.canonical_question(&id)?);
        }
        questions.remove(&unit.id);
        Ok(Some(UnitDetail {
            questions: units_by_id(&self.conn, &questions)?,
            incoming: linked("target_id", "source_id")?,
            outgoing: linked("source_id", "target_id")?,
            downstream_dependents,
            cited_by,
            unit,
        }))
    }

    /// Every version ever published, newest first. Edits never erase anything.
    pub fn history(&self, raw: &str) -> Result<Vec<UnitVersion>> {
        let Some(id) = self.resolve_id(raw)? else { return Ok(Vec::new()) };
        let mut stmt = self.conn.prepare_cached(
            "SELECT v.version, v.commit_id, c.payload, v.data FROM versions v JOIN commits c ON c.id = v.commit_id
             WHERE v.unit_id = ?1 ORDER BY v.version DESC",
        )?;
        let rows = stmt.query_map([&id], |r| {
            let payload: serde_json::Value = index::json_column(r, 2)?;
            Ok(UnitVersion {
                version: r.get::<_, i64>(0)? as u64,
                commit_id: r.get(1)?,
                message: payload["message"].as_str().unwrap_or("").to_string(),
                unit: index::json_column(r, 3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Render an argument against the current state of everything it cites.
    pub fn argument(&self, raw: &str) -> Result<Option<ArgumentView>> {
        let Some(unit) = self.get_unit(raw)? else { return Ok(None) };
        if unit.kind != UnitKind::Argument {
            return Err(StoreError::Invalid(format!("\"{}\" is a {}, not an argument", unit.title, unit.kind.as_str())));
        }
        let cites: BTreeSet<String> = unit.sections.iter().flat_map(|s| s.cites.iter().cloned()).collect();
        let around = self.neighbourhood(&cites, 1, MAX_LIMIT)?;
        let units: BTreeMap<String, Unit> = around.units.into_iter().map(|u| (u.id.clone(), u)).collect();
        Ok(Some(render_argument(&unit, &units, &around.edges)))
    }

    fn commit_views(&self, sql: &str, params: impl rusqlite::Params) -> Result<Vec<CommitView>> {
        let mut stmt = self.conn.prepare_cached(sql)?;
        let rows = stmt.query_map(params, |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                index::json_column(r, 2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, payload, signature, received_at, not_applied) = row?;
            let payload = parse_payload(&payload).map_err(|e| StoreError::Corrupted(index::describe(&e)))?;
            out.push(CommitView { id, payload, signature, received_at, not_applied });
        }
        Ok(out)
    }

    pub fn list_commits(&self, limit: usize) -> Result<Vec<CommitView>> {
        self.commit_views(
            "SELECT id, payload, signature, received_at, not_applied FROM commits ORDER BY seq DESC LIMIT ?1",
            [limit.min(MAX_LIMIT) as i64],
        )
    }

    /// Commits are shown by their first characters, so accept those too.
    pub(crate) fn full_commit_id(&self, id: &str) -> Result<Option<String>> {
        if id.len() < 8 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(None);
        }
        let mut stmt = self.conn.prepare("SELECT id FROM commits WHERE id >= ?1 AND id < ?1 || 'g' LIMIT 2")?;
        let mut found = stmt.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(if found.len() == 1 { found.pop() } else { None })
    }

    pub fn get_commit(&self, id: &str) -> Result<Option<CommitView>> {
        let Some(id) = self.full_commit_id(id)? else { return Ok(None) };
        Ok(self
            .commit_views("SELECT id, payload, signature, received_at, not_applied FROM commits WHERE id = ?1", [id])?
            .pop())
    }

    /// The exact signed text, so anyone can check it without trusting this node.
    pub fn get_signed_commit(&self, id: &str) -> Result<Option<SignedCommit>> {
        let Some(id) = self.full_commit_id(id)? else { return Ok(None) };
        Ok(Some(self.conn.query_row("SELECT id, payload, signature FROM commits WHERE id = ?1", [id], |r| {
            Ok(SignedCommit { id: r.get(0)?, payload: r.get(1)?, signature: index::json_column(r, 2)? })
        })?))
    }

    pub fn problem_situations(&self) -> Result<Vec<ProblemSituation>> {
        Ok(detect_problem_situations(&self.snapshot()?))
    }

    pub fn conflicts(&self) -> Result<Vec<MeasurementConflict>> {
        let findings: Vec<Unit> = select_json(&self.conn, "SELECT data FROM units WHERE kind = 'finding' ORDER BY id", [])?;
        Ok(detect_conflicts(&findings))
    }

    pub fn explanatory_stats(&self) -> Result<Vec<ExplanatoryStats>> {
        Ok(compute_explanatory_stats(&self.snapshot()?))
    }

    fn neighbourhood(&self, seeds: &BTreeSet<String>, hops: usize, max_units: usize) -> Result<GraphSnapshot> {
        let mut seen: BTreeSet<String> = seeds.iter().take(max_units).cloned().collect();
        let mut frontier: Vec<String> = seen.iter().cloned().collect();
        for _ in 0..hops {
            let next = strings(
                &self.conn,
                "SELECT target_id FROM edges WHERE source_id IN (SELECT value FROM json_each(?1))
                 UNION SELECT source_id FROM edges WHERE target_id IN (SELECT value FROM json_each(?1))",
                [id_list(&frontier)],
            )?;
            frontier = Vec::new();
            for id in next {
                if seen.len() < max_units && seen.insert(id.clone()) {
                    frontier.push(id);
                }
            }
        }
        let units = units_by_id(&self.conn, &seen)?;
        let edges = self.edges_among(&units)?;
        Ok(GraphSnapshot { units, edges })
    }

    /// A brief around a search or a unit.
    pub fn brief(&self, query: Option<&str>, unit_id: Option<&str>, hops: usize) -> Result<TopicBrief> {
        let empty = |label: &str| build_topic_brief(&GraphSnapshot::default(), &[], label, None);
        let clean = |s: Option<&str>| s.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        let (seeds, label, focus) = if let Some(raw) = clean(unit_id) {
            match self.get_unit(&raw)? {
                Some(u) => (vec![u.id.clone()], u.title.clone(), Some(u.id)),
                None => return Ok(empty(&raw)),
            }
        } else if let Some(q) = clean(query) {
            let found = self.query(&QueryFilter { search: Some(q.clone()), limit: Some(12), ..Default::default() })?;
            (found.units.into_iter().map(|u| u.id).collect(), q, None)
        } else {
            return Ok(empty("Knowledge frontier"));
        };
        self.brief_around(&seeds, &label, focus.as_deref(), hops)
    }

    fn brief_around(&self, seeds: &[String], label: &str, focus: Option<&str>, hops: usize) -> Result<TopicBrief> {
        let around = self.neighbourhood(&seeds.iter().cloned().collect(), hops.clamp(1, 2), 80)?;
        Ok(build_topic_brief(&around, seeds, label, focus))
    }

    /// Everything that cites a paper, by arXiv ID, DOI or URL.
    pub fn lookup_source(&self, raw: &str, hops: usize) -> Result<TopicBrief> {
        let seeds = strings(
            &self.conn,
            "SELECT unit_id FROM unit_sources WHERE source = ?1 ORDER BY unit_id LIMIT 60",
            [normalize_source(raw)],
        )?;
        self.brief_around(&seeds, raw.trim(), None, hops)
    }

    pub fn dossier(&self, domain: &str) -> Result<DomainDossier> {
        if domain.is_empty() || domain == "all" {
            return Ok(build_domain_dossier(&self.snapshot()?, domain));
        }
        let mut ids: BTreeSet<String> =
            strings(&self.conn, "SELECT id FROM units WHERE domain = ?1 COLLATE NOCASE", [domain])?.into_iter().collect();
        // Units elsewhere that share tags are possible links between fields.
        let related = strings(
            &self.conn,
            "SELECT DISTINCT b.unit_id FROM unit_tags a JOIN unit_tags b ON a.tag = b.tag
             WHERE a.unit_id IN (SELECT value FROM json_each(?1)) LIMIT 2000",
            [id_list(&ids)],
        )?;
        ids.extend(related);
        Ok(build_domain_dossier(&self.neighbourhood(&ids, 1, 10_000)?, domain))
    }

    pub fn frontier(&self, limit: usize) -> Result<FrontierSnapshot> {
        let limit = limit.clamp(1, 100);
        // Candidates for each panel, newest first, with headroom for filtering.
        let ids = strings(
            &self.conn,
            "SELECT id FROM (SELECT id FROM units WHERE evidence = 'disputed' ORDER BY updated_at DESC LIMIT ?1)
             UNION SELECT id FROM (SELECT id FROM units WHERE kind = 'problem' AND status = 'active' ORDER BY updated_at DESC LIMIT ?1)
             UNION SELECT id FROM (SELECT id FROM units WHERE kind = 'explanation' AND status IN ('conjecture', 'contested', 'surviving') ORDER BY updated_at DESC LIMIT ?1)
             UNION SELECT id FROM (SELECT id FROM units u WHERE kind = 'finding' AND status = 'active'
                AND NOT EXISTS (SELECT 1 FROM edges e WHERE e.source_id = u.id AND e.kind IN ('supports', 'challenges', 'replicates'))
                ORDER BY updated_at DESC LIMIT ?1)
             UNION SELECT id FROM (SELECT id FROM units ORDER BY updated_at DESC LIMIT ?1)",
            [(limit * 4) as i64],
        )?;
        let around = self.neighbourhood(&ids.into_iter().collect(), 1, 4 * MAX_LIMIT)?;
        let mut stmt = self
            .conn
            .prepare_cached("SELECT tag, count(*) AS n FROM unit_tags GROUP BY tag ORDER BY n DESC, tag LIMIT 12")?;
        let tags = stmt
            .query_map([], |r| Ok(TagCount { tag: r.get(0)?, count: r.get::<_, i64>(1)? as usize }))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let totals = (
            self.count("SELECT count(*) FROM units")?,
            self.count("SELECT count(*) FROM edges")?,
            self.count("SELECT count(*) FROM commits")?,
        );
        Ok(build_frontier(&around, self.list_commits(limit)?, totals, tags, limit))
    }

    /// Unreviewed work, most relied-on first. Papers get reviewed when they are
    /// submitted; this puts reviewers where a mistake would cost the most.
    pub fn review_queue(&self, reviewer_key: Option<&str>, limit: usize) -> Result<Vec<ReviewRequest>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT u.data, (
                SELECT count(DISTINCT x) FROM (
                    SELECT source_id AS x FROM edges WHERE target_id = u.id AND kind = 'depends_on'
                    UNION ALL SELECT target_id FROM edges WHERE source_id = u.id AND kind IN ('supports', 'challenges', 'produced')
                    UNION ALL SELECT argument_id FROM citations WHERE unit_id = u.id
                )) AS n
             FROM units u
             WHERE u.evidence = 'unreviewed' AND u.kind IN ('finding', 'explanation', 'argument', 'procedure') AND u.author_key != ?1
             ORDER BY n DESC, u.created_at, u.id LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![reviewer_key.unwrap_or(""), limit.clamp(1, 200) as i64], |r| {
            Ok((index::json_column::<Unit>(r, 0)?, r.get::<_, i64>(1)? as usize))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (unit, relied_on_by) = row?;
            let reason = if unit.trust.uncounted_reviews > 0 {
                "only reviewed in an earlier version, or by someone who isn't independent"
            } else if unit.origin == Origin::Extracted {
                "transcribed from a publication: check it against the quoted passage"
            } else if unit.author_kind == AuthorKind::Agent {
                "written by an agent and not checked by a person"
            } else {
                "not reviewed by anyone independent"
            };
            out.push(ReviewRequest { unit, relied_on_by, reason: reason.to_string() });
        }
        Ok(out)
    }

    pub fn list_contributors(&self) -> Result<Vec<ContributorSummary>> {
        let profiles = index::load_profiles(&self.conn)?;
        let trusted = index::load_trusted(&self.conn, self.config())?;
        let mut stmt = self.conn.prepare_cached(
            "SELECT c.author_key, c.author, c.author_kind, n, first FROM commits c JOIN (
                SELECT author_key, max(seq) AS last, count(*) AS n, min(received_at) AS first FROM commits GROUP BY author_key
             ) g ON g.last = c.seq ORDER BY first, c.author_key",
        )?;
        let mut out = stmt
            .query_map([], |r| {
                let key_id: String = r.get(0)?;
                Ok(ContributorSummary {
                    handle: r.get(1)?,
                    author_kind: AuthorKind::parse(&r.get::<_, String>(2)?).unwrap_or_default(),
                    profile: profiles.get(&key_id).cloned().unwrap_or_default(),
                    trusted: trusted.as_ref().map(|t| t.contains(&key_id)),
                    vouched_by: Vec::new(),
                    other_keys_with_handle: Vec::new(),
                    commits: r.get::<_, i64>(3)? as usize,
                    first_seen: r.get(4)?,
                    key_id,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut by_handle: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for c in &out {
            by_handle.entry(c.handle.to_lowercase()).or_default().push(c.key_id.clone());
        }
        for c in &mut out {
            c.vouched_by = strings(&self.conn, "SELECT from_key FROM vouches WHERE to_key = ?1 ORDER BY from_key", [&c.key_id])?;
            c.other_keys_with_handle =
                by_handle[&c.handle.to_lowercase()].iter().filter(|k| **k != c.key_id).cloned().collect();
        }
        Ok(out)
    }

    /// Look up a contributor by key ID, or by handle if only one key uses it.
    pub fn contributor(&self, who: &str) -> Result<Option<Contributor>> {
        let all = self.list_contributors()?;
        let matches: Vec<_> = all.iter().filter(|c| c.key_id == who || c.handle.eq_ignore_ascii_case(who)).collect();
        let summary = match matches.as_slice() {
            [] => return Ok(None),
            [one] => (*one).clone(),
            many => {
                let keys: Vec<&str> = many.iter().map(|c| c.key_id.as_str()).collect();
                return Err(StoreError::Invalid(format!("several keys use the handle \"{who}\": {}", keys.join(", "))));
            }
        };
        let key = &summary.key_id;
        let units: Vec<Unit> =
            select_json(&self.conn, "SELECT data FROM units WHERE author_key = ?1 ORDER BY created_at DESC, id", [key])?;
        let mut record = ContributionRecord::default();
        for u in &units {
            if u.origin == Origin::Extracted {
                record.extracted_units += 1;
            } else {
                *record.original_units.entry(u.kind.as_str().to_string()).or_default() += 1;
                record.reproduced_by_others += usize::from(u.evidence == EvidenceLevel::Reproduced);
            }
            record.retracted_by_self += usize::from(!u.is_live());
            match u.kind {
                UnitKind::Review => record.reviews_given += 1,
                UnitKind::Criticism => record.criticisms_made += 1,
                _ => {}
            }
        }
        let count = |sql: &str| -> Result<usize> {
            Ok(self.conn.query_row(sql, [key], |r| r.get::<_, i64>(0)).optional()?.unwrap_or(0) as usize)
        };
        record.replications_done = count(
            "SELECT count(DISTINCT e.source_id) FROM edges e JOIN units t ON t.id = e.target_id
             WHERE e.author_key = ?1 AND e.kind = 'replicates' AND t.author_key != ?1",
        )?;
        record.criticisms_that_led_to_change = count(
            "SELECT count(DISTINCT e.source_id) FROM edges e
             JOIN units s ON s.id = e.source_id AND s.author_key = ?1 AND s.kind = 'criticism'
             JOIN units t ON t.id = e.target_id AND t.author_key != ?1
             WHERE e.kind = 'challenges' AND json_extract(t.data, '$.version') > json_extract(e.data, '$.target_version')",
        )?;
        record.built_on_by = count(
            "SELECT count(DISTINCT e.author_key) FROM edges e JOIN units t ON t.id = e.target_id
             WHERE t.author_key = ?1 AND e.author_key != ?1 AND e.kind IN ('depends_on', 'replicates', 'supports')",
        )?;
        let orcid = summary.profile.orcid.clone().unwrap_or_default();
        record.credited_on = strings(
            &self.conn,
            "SELECT u.id FROM units u WHERE u.author_key != ?1 AND EXISTS (
                SELECT 1 FROM json_each(u.data, '$.credits') c
                WHERE json_extract(c.value, '$.key_id') = ?1 OR (?2 != '' AND json_extract(c.value, '$.orcid') = ?2)
             ) ORDER BY u.id",
            params![key, orcid],
        )?;
        let recent_units = units.into_iter().take(20).collect();
        Ok(Some(Contributor { summary, record, recent_units }))
    }

    /// A BibTeX entry for citing a unit in an ordinary paper.
    pub fn bibtex(&self, raw: &str) -> Result<Option<String>> {
        let Some(u) = self.get_unit(raw)? else { return Ok(None) };
        let clean = |t: &str| scios_core::argument::latex_escape(t);
        let authors: Vec<String> = if u.credits.is_empty() {
            vec![clean(&u.author)]
        } else {
            u.credits.iter().map(|c| clean(&c.name)).collect()
        };
        let year = u.created_at.get(..4).unwrap_or("");
        Ok(Some(format!(
            "@misc{{{},\n  title = {{{}}},\n  author = {{{}}},\n  year = {{{year}}},\n  note = {{science-os {} \\texttt{{{}}}, version {}, BLAKE3 {}}}\n}}\n",
            slug_of(&u.id),
            clean(&u.title),
            authors.join(" and "),
            u.kind.as_str(),
            clean(&u.id),
            u.version,
            u.content_hash
        )))
    }

    /// Links of one kind into a unit.
    pub fn links_to(&self, id: &str, kind: EdgeKind) -> Result<Vec<Edge>> {
        select_json(
            &self.conn,
            "SELECT data FROM edges WHERE target_id = ?1 AND kind = ?2 ORDER BY created_at, id",
            [id, kind.as_str()],
        )
    }
}

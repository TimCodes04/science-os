//! Finding things, and reading them as questions rather than units.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::params_from_iter;
use rusqlite::types::Value as SqlValue;
use scios_core::text::{edit_distance, fold, words};
use scios_core::{
    build_question, scale_of, understand, Edge, Measurement, QuestionParts, QuestionView, Standing,
    Understood, Unit, UnitKind, UnitStatus,
};
use serde::{Deserialize, Serialize};

use crate::index::{self, id_list, select_json, strings, units_by_id};
use crate::views::{MAX_LIMIT, RELEVANCE};
use crate::{Result, ScienceStore};

/// Units looked at for one search. Beyond this, more words help more than more
/// results.
const HITS: usize = 80;
const TERMS: usize = 24;

/// Words that carry no meaning in a search. Dropped unless nothing else is left.
const FILLER: &[&str] = &[
    "a", "an", "and", "any", "are", "as", "at", "be", "been", "by", "can", "could", "did", "do", "does", "for", "from",
    "had", "has", "have", "how", "i", "in", "into", "is", "it", "its", "many", "much", "not", "of", "on", "or", "our",
    "should", "so", "than", "that", "the", "their", "there", "these", "they", "this", "to", "was", "we", "were", "what",
    "when", "where", "which", "who", "whose", "why", "will", "with", "would",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Correction {
    pub from: String,
    pub to: String,
}

/// A search turned into index terms.
#[derive(Debug, Default)]
pub(crate) struct Terms {
    /// One index expression per word or phrase; each lists its alternatives.
    each: Vec<String>,
    pub corrected: Vec<Correction>,
    /// Words that occur nowhere, so they can't narrow anything down.
    pub unknown: Vec<String>,
}

impl Terms {
    pub fn all(&self) -> Option<String> {
        (!self.each.is_empty()).then(|| self.each.join(" AND "))
    }
    pub fn any(&self) -> String {
        self.each.join(" OR ")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FoundValue {
    pub unit: Unit,
    pub measurement: Measurement,
}

/// What a question comes down to, for lists.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuestionBrief {
    pub question: Unit,
    pub standing: Standing,
    pub summary: Vec<String>,
    pub answers: Vec<Unit>,
    /// Current values as `[value, minus, plus]`, in the unit the question asks for.
    pub values: Vec<(f64, f64, f64)>,
    /// What in it matched the search. Empty in a plain list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matched: Vec<Unit>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SearchResults {
    pub understood: Understood,
    pub corrected: Vec<Correction>,
    pub unknown: Vec<String>,
    /// Nothing has all the words, so these have some of them.
    pub loose: bool,
    /// Reported values inside the range asked for.
    pub values: Vec<FoundValue>,
    pub questions: Vec<QuestionBrief>,
    /// Matches that belong to no question yet.
    pub others: Vec<Unit>,
    /// How many units match in all.
    pub total: usize,
}

/// One line of a list shown while typing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Suggestion {
    pub id: String,
    pub kind: UnitKind,
    pub title: String,
}

fn quoted(text: &str) -> String {
    format!("\"{text}\"")
}

impl ScienceStore {
    fn occurs(&self, term: &str) -> Result<bool> {
        Ok(self.conn.prepare_cached("SELECT 1 FROM units_fts WHERE units_fts MATCH ?1 LIMIT 1")?.exists([term])?)
    }

    fn nearest_word(&self, word: &str) -> Result<Option<String>> {
        let limit = match word.chars().count() {
            // Short words are one letter away from other real ones: size, site.
            0..=4 => return Ok(None),
            5..=7 => 1,
            _ => 2,
        };
        let mut stmt = self.conn.prepare_cached("SELECT word FROM words WHERE length(word) BETWEEN ?1 AND ?2")?;
        let len = word.chars().count();
        let mut rows = stmt.query([(len - limit) as i64, (len + limit) as i64])?;
        let mut best: Option<(usize, bool, String)> = None;
        while let Some(row) = rows.next()? {
            let candidate: String = row.get(0)?;
            if let Some(distance) = edit_distance(word, &candidate, limit) {
                // People rarely get the first letter wrong.
                let other_start = candidate.chars().next() != word.chars().next();
                let found = (distance, other_start, candidate);
                if best.as_ref().is_none_or(|b| found < *b) {
                    best = Some(found);
                }
            }
        }
        Ok(best.map(|(_, _, w)| w))
    }

    /// Alternatives for one word: itself, words it is the beginning of, what it
    /// abbreviates, and failing all of those the nearest known word.
    fn alternatives(&self, word: &str, terms: &mut Terms) -> Result<Option<String>> {
        let mut any: Vec<String> = Vec::new();
        if self.occurs(&quoted(word))? {
            any.push(quoted(word));
        } else {
            let found = strings(
                &self.conn,
                "SELECT word FROM words WHERE word >= ?1 AND word < ?1 || char(1114111) ORDER BY length(word), word LIMIT 25",
                [word],
            )?;
            if found.len() > TERMS || word.starts_with(|c: char| c.is_ascii_digit()) {
                any.push(format!("{}*", quoted(word)));
            } else {
                any.extend(found.iter().map(|w| quoted(w)));
            }
        }
        any.extend(strings(&self.conn, "SELECT long FROM abbreviations WHERE short = ?1 LIMIT 5", [word])?.iter().map(|l| quoted(l)));
        any.retain(|t| self.occurs(t).unwrap_or(false));
        if any.is_empty() {
            if let Some(near) = self.nearest_word(word)? {
                terms.corrected.push(Correction { from: word.to_string(), to: near.clone() });
                any.push(quoted(&near));
            }
        }
        if any.is_empty() {
            terms.unknown.push(word.to_string());
            return Ok(None);
        }
        Ok(Some(format!("({})", any.join(" OR "))))
    }

    pub(crate) fn search_terms(&self, text: &str) -> Result<Terms> {
        let mut terms = Terms::default();
        // Decimals and identifiers are one thing: 0.593, 1807.06209.
        let mut parts: Vec<(String, bool)> = Vec::new();
        for chunk in text.split_whitespace() {
            let folded = fold(chunk);
            let trimmed = folded.trim_matches(|c: char| !c.is_alphanumeric());
            let number = trimmed.contains('.') && trimmed.chars().all(|c| c.is_ascii_digit() || c == '.');
            if number {
                parts.push((words(trimmed).collect::<Vec<_>>().join(" "), true));
            } else {
                parts.extend(words(&folded).map(|w| (w.to_string(), false)));
            }
        }
        if parts.iter().any(|(w, _)| !FILLER.contains(&w.as_str())) {
            parts.retain(|(w, _)| !FILLER.contains(&w.as_str()));
        }
        parts.truncate(TERMS);

        // A phrase someone abbreviated elsewhere: "cosmic microwave background".
        let whole = parts.iter().map(|(w, _)| w.as_str()).collect::<Vec<_>>().join(" ");
        let mut stmt = self.conn.prepare_cached("SELECT long, short FROM abbreviations WHERE instr(?1, long) > 0 ORDER BY length(long) DESC")?;
        let known: Vec<(String, String)> =
            stmt.query_map([&whole], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;

        let mut i = 0;
        while i < parts.len() {
            let phrase = known.iter().find(|(long, _)| {
                let n = long.split(' ').count();
                parts.len() >= i + n && parts[i..i + n].iter().map(|(w, _)| w.as_str()).eq(long.split(' '))
            });
            let (word, number) = &parts[i];
            if let Some((long, _)) = phrase {
                let shorts = known.iter().filter(|(l, _)| l == long).map(|(_, s)| quoted(s));
                terms.each.push(format!("({})", std::iter::once(quoted(long)).chain(shorts).collect::<Vec<_>>().join(" OR ")));
                i += long.split(' ').count();
                continue;
            }
            if *number {
                let term = format!("{}*", quoted(word));
                if self.occurs(&term)? {
                    terms.each.push(term);
                } else {
                    terms.unknown.push(word.replace(' ', "."));
                }
            } else if let Some(term) = self.alternatives(word, &mut terms)? {
                terms.each.push(term);
            }
            i += 1;
        }
        Ok(terms)
    }

    fn hits(&self, expression: &str, limit: usize) -> Result<Vec<String>> {
        strings(
            &self.conn,
            &format!(
                "SELECT u.id FROM units_fts JOIN units u ON u.rid = units_fts.rowid
                 WHERE units_fts MATCH ?1 AND u.status != 'retracted' ORDER BY {RELEVANCE} LIMIT {limit}"
            ),
            [expression],
        )
    }

    /// The nearest questions each unit bears on, following links upwards: a
    /// review to its claim, a claim to what it answers, a measurement to the
    /// question that asks for its quantity.
    pub(crate) fn questions_of(&self, ids: &[String]) -> Result<BTreeMap<String, Vec<String>>> {
        let mut stmt = self.conn.prepare_cached(
            "WITH RECURSIVE up(seed, id, depth) AS (
                SELECT value, value, 0 FROM json_each(?1)
                UNION
                SELECT up.seed, next.id, up.depth + 1 FROM up JOIN (
                    SELECT source_id AS lower, target_id AS id FROM edges
                        WHERE kind IN ('resolves', 'supports', 'challenges', 'produced', 'replicates', 'reviews', 'supersedes')
                    UNION ALL SELECT argument_id, unit_id FROM citations
                    UNION ALL SELECT q.unit_id, a.unit_id FROM quantities q JOIN asks a ON a.metric = q.metric AND a.subject = q.subject
                ) next ON next.lower = up.id
                WHERE up.depth < 4 AND NOT EXISTS (SELECT 1 FROM units p WHERE p.id = up.id AND p.kind = 'problem')
             )
             SELECT up.seed, up.id, min(up.depth) FROM up JOIN units u ON u.id = up.id
             WHERE u.kind = 'problem' AND u.status != 'retracted' GROUP BY up.seed, up.id ORDER BY up.seed, 3, up.id",
        )?;
        let rows = stmt.query_map([id_list(ids)], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)?)))?;
        let mut out: BTreeMap<String, (i64, Vec<String>)> = BTreeMap::new();
        for row in rows {
            let (seed, question, depth): (String, String, i64) = row?;
            let entry = out.entry(seed).or_insert((depth, Vec::new()));
            if entry.0 == depth {
                entry.1.push(question);
            }
        }
        Ok(out.into_iter().map(|(seed, (_, questions))| (seed, questions)).collect())
    }

    fn found_values(&self, asked: &Understood, terms: &Terms) -> Result<Vec<FoundValue>> {
        let (Some(range), Some(all)) = (&asked.range, terms.all()) else { return Ok(Vec::new()) };
        let mut clauses = vec!["u.status != 'retracted'".to_string()];
        let mut args: Vec<SqlValue> = Vec::new();
        let mut bind = |v: SqlValue| {
            args.push(v);
            format!("?{}", args.len())
        };
        let to_scale = range.unit.as_deref().map(scale_of);
        let column = match &to_scale {
            Some((scale, _)) => {
                clauses.push(format!("q.scale = {}", bind(SqlValue::Text(scale.clone()))));
                "q.scaled"
            }
            None => "q.value",
        };
        let scaled = |v: f64| to_scale.as_ref().map_or(v, |(_, by)| v * by.scale + by.offset);
        // A limit says something about a range only on its own side.
        if let Some(min) = range.min {
            clauses.push(format!("{column} >= {} AND q.bound != 'upper_limit'", bind(SqlValue::Real(scaled(min)))));
        }
        if let Some(max) = range.max {
            clauses.push(format!("{column} <= {} AND q.bound != 'lower_limit'", bind(SqlValue::Real(scaled(max)))));
        }
        if let Some(level) = asked.evidence {
            clauses.push(format!("u.evidence = {}", bind(SqlValue::Text(level.as_str().into()))));
        }
        let find = |id_filter: String, term: String| -> Result<Vec<FoundValue>> {
            let mut args = args.clone();
            args.push(SqlValue::Text(term));
            let mut stmt = self.conn.prepare(&format!(
                "SELECT u.data, q.data FROM quantities q JOIN units u ON u.id = q.unit_id
                 WHERE {} AND q.id IN ({id_filter}) ORDER BY q.scaled DESC, u.id LIMIT 200",
                clauses.join(" AND ")
            ))?;
            let rows = stmt.query_map(params_from_iter(args.iter()), |r| {
                Ok(FoundValue { unit: index::json_column(r, 0)?, measurement: index::json_column(r, 1)? })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        };
        let n = args.len() + 1;
        // The quantity itself, or one asked for by a question that goes by this name.
        let named = format!(
            "SELECT rowid FROM quantities_fts WHERE quantities_fts MATCH '{{metric}} : (' || ?{n} || ')'
             UNION SELECT q.id FROM units_fts f JOIN units p ON p.rid = f.rowid JOIN asks a ON a.unit_id = p.id
                JOIN quantities q ON q.metric = a.metric AND q.subject = a.subject WHERE units_fts MATCH ?{n}"
        );
        let found = find(named, all.clone())?;
        if !found.is_empty() {
            return Ok(found);
        }
        // "critical temperature YBCO above 77 K": some words name the subject.
        let around = format!(
            "SELECT rowid FROM quantities_fts WHERE quantities_fts MATCH ?{n}
                AND rowid IN (SELECT rowid FROM quantities_fts WHERE quantities_fts MATCH '{{metric}} : (' || replace(?{n}, ' AND ', ' OR ') || ')')"
        );
        find(around, all)
    }

    pub fn search(&self, text: &str, limit: usize) -> Result<SearchResults> {
        let asked = understand(text);
        let terms = self.search_terms(&asked.words)?;
        let values = self.found_values(&asked, &terms)?;
        let Some(strict) = terms.all() else {
            return Ok(SearchResults { understood: asked, unknown: terms.unknown, ..Default::default() });
        };
        let mut expression = strict;
        let mut hits = self.hits(&expression, HITS)?;
        let loose = hits.is_empty();
        if loose {
            expression = terms.any();
            hits = self.hits(&expression, HITS)?;
        }
        let total: i64 = self
            .conn
            .prepare_cached("SELECT count(*) FROM units_fts JOIN units u ON u.rid = units_fts.rowid WHERE units_fts MATCH ?1 AND u.status != 'retracted'")?
            .query_row([&expression], |r| r.get(0))?;

        // Someone who asks for a range wants those values, not every mention.
        let ids: Vec<String> = if values.is_empty() {
            hits
        } else {
            let mut seen = BTreeSet::new();
            values.iter().map(|v| v.unit.id.clone()).filter(|id| seen.insert(id.clone())).take(HITS).collect()
        };
        let belongs = self.questions_of(&ids)?;
        // The best match decides, and further ones add a little, so one long
        // debate doesn't outrank the question that was actually typed.
        let mut scores: BTreeMap<String, (f64, Vec<&String>)> = BTreeMap::new();
        for (rank, id) in ids.iter().enumerate() {
            for question in belongs.get(id).into_iter().flatten() {
                let question = self.canonical_question(question)?;
                let entry = scores.entry(question.clone()).or_default();
                let points = 1.0 / (rank as f64 + 2.0);
                entry.0 += if entry.1.is_empty() { points } else { 0.1 * points };
                if question != *id {
                    entry.1.push(id);
                }
            }
        }
        let mut ranked: Vec<(String, f64, Vec<&String>)> = scores.into_iter().map(|(q, (s, m))| (q, s, m)).collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));

        let by_id: BTreeMap<String, Unit> = units_by_id(&self.conn, &ids)?.into_iter().map(|u| (u.id.clone(), u)).collect();
        let mut questions = Vec::new();
        for (id, _, matched) in ranked.into_iter().take(limit) {
            let Some(mut brief) = self.question(&id)?.map(brief_of) else { continue };
            brief.matched = matched.iter().take(5).filter_map(|id| by_id.get(*id)).cloned().collect();
            questions.push(brief);
        }
        let others = ids
            .iter()
            .filter(|id| !belongs.contains_key(*id))
            .filter_map(|id| by_id.get(id))
            .take(limit)
            .cloned()
            .collect();
        Ok(SearchResults {
            understood: asked,
            corrected: terms.corrected,
            unknown: terms.unknown,
            loose,
            values,
            questions,
            others,
            total: total as usize,
        })
    }

    /// Titles to offer while someone types. Questions first.
    pub fn suggest(&self, text: &str, limit: usize) -> Result<Vec<Suggestion>> {
        let terms = self.search_terms(&understand(text).words)?;
        let Some(all) = terms.all().filter(|_| terms.unknown.is_empty()) else { return Ok(Vec::new()) };
        let ids = self.hits(&all, 40)?;
        let units = units_by_id(&self.conn, &ids)?;
        let mut found: Vec<&Unit> = ids
            .iter()
            .filter_map(|id| units.iter().find(|u| u.id == *id))
            .filter(|u| !matches!(u.kind, UnitKind::Review | UnitKind::Criticism | UnitKind::Procedure) && u.status != UnitStatus::Superseded)
            .collect();
        found.sort_by_key(|u| u.kind != UnitKind::Problem);
        Ok(found.into_iter().take(limit).map(|u| Suggestion { id: u.id.clone(), kind: u.kind, title: u.title.clone() }).collect())
    }

    /// Links that merge two questions: made by the replaced question's author,
    /// or by someone this node trusts. The same rule as for its status.
    fn merges(&self, from: &str, column: &str) -> Result<Vec<String>> {
        let edges: Vec<Edge> = select_json(
            &self.conn,
            &format!(
                "SELECT e.data FROM edges e JOIN units a ON a.id = e.source_id JOIN units b ON b.id = e.target_id
                 WHERE e.{column} = ?1 AND e.kind = 'supersedes' AND a.kind = 'problem' AND b.status = 'superseded'
                   AND a.status != 'retracted' ORDER BY e.id"
            ),
            [from],
        )?;
        if edges.is_empty() {
            return Ok(Vec::new());
        }
        let trusted = index::load_trusted(&self.conn, self.config())?;
        let mut out = Vec::new();
        for e in edges {
            let owner = self.get_unit(&e.target_id)?.map(|u| u.author_key);
            if owner.as_ref() == Some(&e.author_key) || trusted.as_ref().is_some_and(|t| t.contains(&e.author_key)) {
                out.push(if column == "target_id" { e.source_id } else { e.target_id });
            }
        }
        Ok(out)
    }

    pub(crate) fn canonical_question(&self, id: &str) -> Result<String> {
        let mut seen = BTreeSet::from([id.to_string()]);
        let mut current = id.to_string();
        while let Some(next) = self.merges(&current, "target_id")?.into_iter().next() {
            if !seen.insert(next.clone()) {
                break;
            }
            current = next;
        }
        Ok(current)
    }

    /// A question with everything that bears on it. A merged question opens as
    /// the one it was merged into.
    pub fn question(&self, raw: &str) -> Result<Option<QuestionView>> {
        let Some(asked) = self.get_unit(raw)? else { return Ok(None) };
        if asked.kind != UnitKind::Problem {
            return Err(crate::StoreError::Invalid(format!("\"{}\" is a {}, not a question", asked.title, asked.kind.as_str())));
        }
        let id = self.canonical_question(&asked.id)?;
        let question = if id == asked.id { asked } else { self.get_unit(&id)?.expect("linked units exist") };
        let mut question_ids = BTreeSet::from([id.clone()]);
        let mut waiting = vec![id];
        while let Some(next) = waiting.pop() {
            for merged in self.merges(&next, "source_id")? {
                if question_ids.insert(merged.clone()) {
                    waiting.push(merged);
                }
            }
        }

        let into = |ids: &BTreeSet<String>, kinds: &str| -> Result<Vec<Edge>> {
            select_json(
                &self.conn,
                &format!(
                    "SELECT e.data FROM edges e JOIN units u ON u.id = e.source_id
                     WHERE e.target_id IN (SELECT value FROM json_each(?1)) AND e.kind IN ({kinds}) AND u.status != 'retracted'
                     ORDER BY e.created_at, e.id LIMIT {MAX_LIMIT}"
                ),
                [id_list(ids)],
            )
        };
        let sources = |edges: &[Edge]| -> BTreeSet<String> { edges.iter().map(|e| e.source_id.clone()).collect() };
        let answers = into(&question_ids, "'resolves'")?;
        let answer_ids = sources(&answers);
        let evidence = into(&answer_ids, "'supports', 'challenges'")?;
        let objections = evidence.iter().filter(|e| e.kind == scios_core::EdgeKind::Challenges).map(|e| e.source_id.clone()).collect();
        let replies = into(&objections, "'resolves', 'challenges'")?;
        let mut edges: BTreeMap<String, Edge> = BTreeMap::new();
        let lateral: Vec<Edge> = select_json(
            &self.conn,
            "SELECT data FROM edges WHERE kind IN ('supersedes', 'relates_to', 'depends_on')
               AND (source_id IN (SELECT value FROM json_each(?1)) OR target_id IN (SELECT value FROM json_each(?1))) LIMIT 200",
            [id_list(&question_ids)],
        )?;
        const MEASURED: &str = "FROM units WHERE kind = 'finding' AND status != 'retracted' AND id IN (
            SELECT q.unit_id FROM asks a JOIN quantities q ON q.metric = a.metric AND q.subject = a.subject WHERE a.unit_id = ?1)";
        let measured_total: i64 =
            self.conn.query_row(&format!("SELECT count(*) {MEASURED}"), [&question.id], |r| r.get(0))?;
        let measured: Vec<Unit> = select_json(
            &self.conn,
            &format!(
                "SELECT data {MEASURED} ORDER BY created_at DESC, id LIMIT {MAX_LIMIT}"
            ),
            [&question.id],
        )?;
        let reruns: Vec<Edge> = select_json(
            &self.conn,
            "SELECT data FROM edges WHERE kind = 'replicates' AND source_id IN (SELECT value FROM json_each(?1))",
            [id_list(measured.iter().map(|u| &u.id))],
        )?;
        for e in answers.into_iter().chain(evidence).chain(reruns).chain(replies).chain(lateral) {
            edges.insert(e.id.clone(), e);
        }
        let mut edges: Vec<Edge> = edges.into_values().collect();
        edges.sort_by(|a, b| (&a.created_at, &a.id).cmp(&(&b.created_at, &b.id)));

        let other_subjects = strings(
            &self.conn,
            "SELECT DISTINCT q.subject_text FROM asks a JOIN quantities q ON q.metric = a.metric
             WHERE a.unit_id = ?1 AND q.subject != a.subject AND q.subject != '' ORDER BY 1 LIMIT 12",
            [&question.id],
        )?;
        let cited: BTreeSet<String> =
            question_ids.iter().chain(&answer_ids).chain(measured.iter().map(|u| &u.id)).cloned().collect();
        let arguments = select_json(
            &self.conn,
            "SELECT u.data FROM units u JOIN citations c ON c.argument_id = u.id
             WHERE c.unit_id IN (SELECT value FROM json_each(?1)) GROUP BY u.id ORDER BY count(*) DESC, u.created_at LIMIT 20",
            [id_list(&cited)],
        )?;
        let ids: BTreeSet<String> = edges
            .iter()
            .flat_map(|e| [e.source_id.clone(), e.target_id.clone()])
            .chain(question_ids.iter().cloned())
            .collect();
        let units = units_by_id(&self.conn, &ids)?;
        Ok(Some(build_question(&question, &QuestionParts { question_ids, units, edges, measured, measured_total: measured_total as usize, arguments, other_subjects })))
    }

    /// Questions, those with the latest activity first.
    pub fn list_questions(&self, limit: usize, offset: usize) -> Result<Vec<QuestionBrief>> {
        let ids = strings(
            &self.conn,
            "SELECT p.id FROM units p WHERE p.kind = 'problem' AND p.status NOT IN ('retracted', 'superseded')
             ORDER BY max(p.updated_at,
                coalesce((SELECT max(e.created_at) FROM edges e WHERE e.target_id = p.id AND e.kind = 'resolves'), ''),
                coalesce((SELECT max(u.created_at) FROM asks a JOIN quantities q ON q.metric = a.metric AND q.subject = a.subject
                    JOIN units u ON u.id = q.unit_id WHERE a.unit_id = p.id), '')) DESC, p.id
             LIMIT ?1 OFFSET ?2",
            [limit.min(100) as i64, offset.min(i64::MAX as usize) as i64],
        )?;
        let mut out = Vec::new();
        for id in ids {
            out.extend(self.question(&id)?.map(brief_of));
        }
        Ok(out)
    }
}

fn brief_of(view: QuestionView) -> QuestionBrief {
    let values = view.values.iter().flat_map(|v| &v.rows);
    QuestionBrief {
        values: values
            .filter(|r| r.is_current() && r.measurement.bound == Default::default())
            .map(|r| (r.value, r.minus.unwrap_or(0.0), r.plus.unwrap_or(0.0)))
            .collect(),
        answers: view.answers.into_iter().map(|a| a.unit).collect(),
        question: view.question,
        standing: view.standing,
        summary: view.summary,
        matched: Vec::new(),
    }
}

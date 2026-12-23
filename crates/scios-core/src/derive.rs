//! Status and evidence, computed from the graph.
//!
//! The computation is layered so it can't loop: withdrawal, then the evidence
//! level of each unit, then the base status of explanations, then supersession.
//! Each layer reads only the ones before it, so the result doesn't depend on
//! the order in which commits arrived.

use std::collections::{BTreeMap, BTreeSet};

use crate::model::*;
use crate::quantity::{compare_sets, Agreement};

/// How many links a change can travel: resolver → challenge → finding →
/// explanation → superseded explanation.
pub const INFLUENCE_RADIUS: usize = 4;

#[derive(Debug, Clone, PartialEq)]
pub struct Derived {
    pub status: UnitStatus,
    pub evidence: EvidenceLevel,
    pub trust: TrustSummary,
}

pub struct Graph<'a> {
    units: BTreeMap<&'a str, &'a Unit>,
    incoming: BTreeMap<&'a str, Vec<&'a Edge>>,
    outgoing: BTreeMap<&'a str, Vec<&'a Edge>>,
    profiles: &'a BTreeMap<String, Profile>,
    /// `None`: this node hasn't chosen whom to trust, so every key counts.
    trusted: Option<&'a BTreeSet<String>>,
}

impl<'a> Graph<'a> {
    pub fn new(
        units: &'a [Unit],
        edges: &'a [Edge],
        profiles: &'a BTreeMap<String, Profile>,
        trusted: Option<&'a BTreeSet<String>>,
    ) -> Self {
        let mut incoming: BTreeMap<&str, Vec<&Edge>> = BTreeMap::new();
        let mut outgoing: BTreeMap<&str, Vec<&Edge>> = BTreeMap::new();
        for e in edges {
            incoming.entry(&e.target_id).or_default().push(e);
            outgoing.entry(&e.source_id).or_default().push(e);
        }
        Self {
            units: units.iter().map(|u| (u.id.as_str(), u)).collect(),
            incoming,
            outgoing,
            profiles,
            trusted,
        }
    }

    fn counts(&self, key: &str) -> bool {
        self.trusted.is_none_or(|t| t.contains(key))
    }

    /// Links of one kind into `id`, from units that haven't been withdrawn.
    fn sources(&self, id: &str, kind: EdgeKind) -> impl Iterator<Item = (&'a Edge, &'a Unit)> + '_ {
        self.incoming
            .get(id)
            .into_iter()
            .flatten()
            .filter(move |e| e.kind == kind)
            .filter_map(|e| Some((*e, *self.units.get(e.source_id.as_str())?)))
            .filter(|(_, u)| u.is_live())
    }

    fn affiliations(&self, unit: &Unit) -> BTreeSet<String> {
        self.profiles
            .get(&unit.author_key)
            .and_then(|p| p.affiliation.as_ref())
            .into_iter()
            .chain(unit.credits.iter().filter_map(|c| c.affiliation.as_ref()))
            .map(|a| a.trim().to_lowercase())
            .filter(|a| !a.is_empty())
            .collect()
    }

    /// Whether a key has a stake in a unit: signed it, is credited on it, or
    /// shares an affiliation with those who did.
    fn is_independent(&self, key: &str, unit: &Unit) -> bool {
        if key == unit.author_key || unit.credits.iter().any(|c| c.key_id.as_deref() == Some(key)) {
            return false;
        }
        let Some(profile) = self.profiles.get(key) else { return true };
        if profile.orcid.is_some() && unit.credits.iter().any(|c| c.orcid == profile.orcid) {
            return false;
        }
        match &profile.affiliation {
            Some(a) => !self.affiliations(unit).contains(&a.trim().to_lowercase()),
            None => true,
        }
    }

    /// Whether `replication` was done by different people than `original`.
    /// For work transcribed from publications, the people are the papers'.
    fn is_independent_work(&self, replication: &Unit, original: &Unit) -> bool {
        let extracted = |u: &Unit| u.origin == Origin::Extracted;
        let credited = |u: &Unit| -> BTreeSet<String> {
            u.credits
                .iter()
                .flat_map(|c| {
                    c.key_id.iter().chain(&c.orcid).cloned().chain([c.name.trim().to_lowercase()])
                })
                .collect()
        };
        if !credited(replication).is_disjoint(&credited(original)) {
            return false;
        }
        let papers = |u: &Unit| -> BTreeSet<(String, String)> {
            u.sources.iter().map(|s| (s.scheme.to_lowercase(), s.id.to_lowercase())).collect()
        };
        match (extracted(replication), extracted(original)) {
            (true, true) => papers(replication).is_disjoint(&papers(original)),
            // Transcribing a paper doesn't make you one of its authors, so you
            // may well be the one to replicate it.
            (false, true) => true,
            (true, false) | (false, false) => self.is_independent(&replication.author_key, original),
        }
    }

    /// Reviews of the current version that count.
    fn reviews(&self, unit: &Unit, trust: &mut TrustSummary) {
        let mut seen = BTreeSet::new();
        for (edge, review) in self.sources(&unit.id, EdgeKind::Reviews) {
            let Some(report) = &review.review else { continue };
            let no_interest = report.competing_interests.trim().eq_ignore_ascii_case("none");
            let current = edge.target_version == unit.version;
            if !current
                || !no_interest
                || !self.counts(&review.author_key)
                || !self.is_independent(&review.author_key, unit)
                || !seen.insert(&review.author_key)
            {
                trust.uncounted_reviews += 1;
            } else if report.verdict == ReviewVerdict::Unsound {
                trust.unsound_reviews += 1;
            } else if review.author_kind == AuthorKind::Human {
                trust.human_reviews += 1;
            } else {
                trust.agent_reviews += 1;
            }
        }
    }

    fn is_rerun(&self, replication: &Unit, original: &Unit) -> bool {
        let runs = |u: &Unit| -> Vec<&'a RunSpec> {
            self.sources(&u.id, EdgeKind::Produced).filter_map(|(_, p)| p.content.run.as_ref()).collect()
        };
        let original = runs(original);
        runs(replication).iter().any(|r| original.iter().any(|o| o.command == r.command && o.inputs == r.inputs))
    }

    /// Whether an objection to `target` has been settled: the objector accepted
    /// an answer, or someone independent of the target's authors did.
    fn is_settled(&self, objection: &Unit, target: &Unit) -> bool {
        self.sources(&objection.id, EdgeKind::Resolves).any(|(edge, _)| {
            edge.author_key == objection.author_key
                || self.counts(&edge.author_key) && self.is_independent(&edge.author_key, target)
        })
    }

    fn open_challenges(&self, unit: &Unit) -> Vec<&'a Unit> {
        let mut found: BTreeMap<&str, &Unit> = BTreeMap::new();
        for (edge, objection) in self.sources(&unit.id, EdgeKind::Challenges) {
            let serious = objection.kind != UnitKind::Criticism
                || objection.criticism_severity.unwrap_or(CriticismSeverity::Substantive)
                    != CriticismSeverity::Minor;
            if serious && self.counts(&edge.author_key) && !self.is_settled(objection, unit) {
                found.insert(&objection.id, objection);
            }
        }
        found.into_values().collect()
    }

    /// A transcribed claim only counts as evidence once someone other than the
    /// transcriber has checked it against the source.
    fn is_admissible(&self, unit: &Unit) -> bool {
        self.counts(&unit.author_key)
            && (unit.origin == Origin::Original || {
                let mut trust = TrustSummary::default();
                self.reviews(unit, &mut trust);
                trust.human_reviews > 0 && trust.unsound_reviews == 0
            })
    }

    fn evidence(&self, unit: &Unit) -> (EvidenceLevel, TrustSummary) {
        let mut t = TrustSummary::default();
        if let Some(reason) = &unit.retraction_reason {
            t.reasons.push(format!("retracted by its author: {reason}"));
            return (EvidenceLevel::Retracted, t);
        }
        self.reviews(unit, &mut t);
        let mut groups = BTreeSet::new();
        let mut rerunners = BTreeSet::new();
        for (edge, rep) in self.sources(&unit.id, EdgeKind::Replicates) {
            if !self.is_admissible(rep) || !self.is_independent_work(rep, unit) || edge.target_version != unit.version {
                continue;
            }
            match replication_outcome(edge, rep, unit) {
                // Running the same code again repeats its mistakes, so it shows the
                // number is real output but not that the claim is right.
                ReplicationOutcome::Reproduced if self.is_rerun(rep, unit) => {
                    if rerunners.insert(&rep.author_key) {
                        t.independent_reruns += 1;
                    }
                }
                ReplicationOutcome::Reproduced => {
                    if groups.insert((&rep.author_key, rep.sources.first().map(|s| &s.id))) {
                        t.independent_replications += 1;
                    }
                }
                ReplicationOutcome::Failed => t.failed_replications += 1,
                ReplicationOutcome::Inconclusive => {}
            }
        }
        let open = self.open_challenges(unit);
        t.open_challenges = open.iter().map(|u| u.id.clone()).collect();

        for u in &open {
            t.reasons.push(format!("open challenge: {}", u.title));
        }
        if t.failed_replications > 0 {
            t.reasons.push(format!("{} independent replication(s) failed", t.failed_replications));
        }
        if t.unsound_reviews > 0 {
            t.reasons.push(format!("{} independent review(s) found it unsound", t.unsound_reviews));
        }
        let disputed = !t.reasons.is_empty();
        if t.independent_reruns > 0 {
            t.reasons.push(format!("the same code gave the same result for {} other person(s)", t.independent_reruns));
        }
        let level = if disputed {
            EvidenceLevel::Disputed
        } else if t.independent_replications > 0 {
            t.reasons.push(format!("reproduced independently {} time(s)", t.independent_replications));
            EvidenceLevel::Reproduced
        } else if t.human_reviews > 0 {
            t.reasons.push(format!("reviewed by {} independent person(s)", t.human_reviews));
            EvidenceLevel::Reviewed
        } else {
            t.reasons.push("no independent person has reviewed or reproduced this version".to_string());
            EvidenceLevel::Unreviewed
        };
        (level, t)
    }

    fn explanation(&self, unit: &Unit) -> (UnitStatus, EvidenceLevel, TrustSummary) {
        let (evidence, mut t) = self.evidence(unit);
        if evidence == EvidenceLevel::Retracted {
            return (UnitStatus::Retracted, evidence, t);
        }
        let supports: BTreeSet<&str> = self
            .sources(&unit.id, EdgeKind::Supports)
            .filter(|(_, s)| s.kind == UnitKind::Finding && self.is_admissible(s))
            .filter(|(_, s)| self.evidence(s).0 != EvidenceLevel::Disputed && self.replacement(s).is_none())
            .map(|(_, s)| s.id.as_str())
            .collect();
        t.supporting_findings = supports.len();

        let refuting = t.open_challenges.iter().find(|id| {
            self.units
                .get(id.as_str())
                .is_some_and(|u| u.kind == UnitKind::Finding && self.evidence(u).0 == EvidenceLevel::Reproduced)
        });
        let status = if let Some(id) = refuting {
            t.reasons.insert(0, format!("contradicted by an independently reproduced finding: {}", self.units[id.as_str()].title));
            UnitStatus::Refuted
        } else if evidence == EvidenceLevel::Disputed {
            UnitStatus::Contested
        } else if unit.forbids.is_empty() {
            t.reasons.insert(0, "forbids nothing, so no test could have ruled it out".to_string());
            UnitStatus::Conjecture
        } else if supports.is_empty() {
            t.reasons.insert(0, "no undisputed finding supports it yet".to_string());
            UnitStatus::Conjecture
        } else {
            t.reasons.insert(0, format!("supported by {} undisputed finding(s), no open challenge", supports.len()));
            UnitStatus::Surviving
        };
        (status, evidence, t)
    }

    /// A newer finding or question that takes this one's place. Only its author
    /// or someone this node trusts can say so: otherwise anyone could bury a
    /// result they dislike by publishing "a newer one".
    fn replacement(&self, unit: &Unit) -> Option<&'a Unit> {
        self.sources(&unit.id, EdgeKind::Supersedes)
            .find(|(edge, _)| {
                edge.author_key == unit.author_key || self.trusted.is_some_and(|t| t.contains(&edge.author_key))
            })
            .map(|(_, s)| s)
    }

    pub fn derive(&self, id: &str) -> Option<Derived> {
        let unit = *self.units.get(id)?;
        if unit.kind == UnitKind::Explanation {
            let (mut status, evidence, mut trust) = self.explanation(unit);
            let successor = self.sources(id, EdgeKind::Supersedes).find(|(edge, s)| {
                self.counts(&edge.author_key) && self.explanation(s).0 == UnitStatus::Surviving
            });
            if let (Some((_, s)), false) =
                (successor, matches!(status, UnitStatus::Retracted | UnitStatus::Refuted))
            {
                status = UnitStatus::Superseded;
                trust.reasons.insert(0, format!("superseded by: {}", s.title));
            }
            return Some(Derived { status, evidence, trust });
        }
        let (evidence, mut trust) = self.evidence(unit);
        let replacement = matches!(unit.kind, UnitKind::Finding | UnitKind::Problem)
            .then(|| self.replacement(unit))
            .flatten();
        let status = if !unit.is_live() {
            UnitStatus::Retracted
        } else if let Some(s) = replacement {
            trust.reasons.insert(0, format!("superseded by: {}", s.title));
            UnitStatus::Superseded
        } else {
            match unit.kind {
                UnitKind::Problem
                    if self.sources(id, EdgeKind::Resolves).any(|(edge, s)| {
                        self.counts(&edge.author_key)
                            && s.kind == UnitKind::Explanation
                            && self.explanation(s).0 == UnitStatus::Surviving
                    }) =>
                {
                    UnitStatus::Resolved
                }
                UnitKind::Criticism => {
                    let targets: Vec<&Unit> = self
                        .outgoing
                        .get(id)
                        .into_iter()
                        .flatten()
                        .filter(|e| e.kind == EdgeKind::Challenges)
                        .filter_map(|e| self.units.get(e.target_id.as_str()).copied())
                        .collect();
                    if !targets.is_empty() && targets.iter().all(|t| self.is_settled(unit, t)) {
                        UnitStatus::Resolved
                    } else {
                        UnitStatus::Active
                    }
                }
                _ => UnitStatus::Active,
            }
        };
        Some(Derived { status, evidence, trust })
    }
}

/// Numbers decide where they can. The author's own reading is used only when
/// nothing is comparable.
pub fn replication_outcome(edge: &Edge, replication: &Unit, original: &Unit) -> ReplicationOutcome {
    match compare_sets(&replication.measurements, &original.measurements).map(|c| c.agreement) {
        Some(Agreement::Consistent) => ReplicationOutcome::Reproduced,
        Some(Agreement::Conflict) => ReplicationOutcome::Failed,
        Some(Agreement::Tension | Agreement::Undetermined) => ReplicationOutcome::Inconclusive,
        None => edge.outcome.unwrap_or(ReplicationOutcome::Inconclusive),
    }
}

/// Keys reachable from this node's roots by vouching, up to `hops` steps.
pub fn trusted_keys(roots: &[String], vouches: &[(String, String)], hops: usize) -> Option<BTreeSet<String>> {
    if roots.is_empty() {
        return None;
    }
    let mut trusted: BTreeSet<String> = roots.iter().cloned().collect();
    let mut frontier = trusted.clone();
    for _ in 0..hops {
        frontier = vouches
            .iter()
            .filter(|(from, to)| frontier.contains(from) && !trusted.contains(to))
            .map(|(_, to)| to.clone())
            .collect();
        trusted.extend(frontier.iter().cloned());
    }
    Some(trusted)
}

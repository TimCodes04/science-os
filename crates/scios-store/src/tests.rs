use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use tempfile::TempDir;

use scios_core::{
    AuthorKind, CriticismSeverity, DiffOp, DiffProposal, DomainPolicy, EdgeKind, Measurement,
    ProblemKind, SourceRef, UnitKind, UnitStatus,
};

use crate::{QueryFilter, ScienceStore};

fn simple_unit(
    id: &str,
    kind: UnitKind,
    title: &str,
    body: &str,
    status: Option<UnitStatus>,
    domain: &str,
) -> DiffOp {
    DiffOp::AddUnit {
        id: Some(id.to_string()),
        kind,
        title: title.to_string(),
        body: body.to_string(),
        status,
        domain: domain.to_string(),
        tags: BTreeSet::new(),
        scope: None,
        assumptions: vec![],
        forbids: vec![],
        criticism_severity: None,
        measurements: vec![],
        artifacts: vec![],
        sources: vec![],
        metadata: BTreeMap::new(),
    }
}

#[test]
fn test1_exploratory_commit_with_measurement() {
    let dir = TempDir::new().unwrap();
    let mut store = ScienceStore::init(dir.path()).unwrap();

    let proposal = DiffProposal {
        author: "researcher-1".to_string(),
        author_kind: AuthorKind::Human,
        message: "Tried X, yielded quantitative finding Y, relates to Z".to_string(),
        operations: vec![
            simple_unit(
                "proc_x",
                UnitKind::Procedure,
                "Annealed temperature schedule X",
                "Switched cosine schedule mid-run.",
                Some(UnitStatus::Active),
                "ml-optimization",
            ),
            DiffOp::AddUnit {
                id: Some("fnd_y".to_string()),
                kind: UnitKind::Finding,
                title: "Loss plateau broke at step 12k".to_string(),
                body: "Measured sharp generalization drop.".to_string(),
                status: Some(UnitStatus::Active),
                domain: "ml-optimization".to_string(),
                tags: ["grokking".to_string()].into_iter().collect(),
                scope: None,
                assumptions: vec![],
                forbids: vec![],
                criticism_severity: None,
                measurements: vec![Measurement {
                    metric: "test_accuracy".to_string(),
                    value: 98.4,
                    uncertainty: Some(0.3),
                    unit: "%".to_string(),
                    conditions: Some("step=12000".to_string()),
                }],
                artifacts: vec![],
                sources: vec![],
                metadata: BTreeMap::new(),
            },
            simple_unit(
                "prob_z",
                UnitKind::Problem,
                "Grokking phase transition mechanism",
                "Open problem Z.",
                Some(UnitStatus::Active),
                "ml-optimization",
            ),
            DiffOp::AddEdge {
                id: None,
                source_id: "proc_x".to_string(),
                target_id: "fnd_y".to_string(),
                kind: EdgeKind::Produced,
                rationale: "Run X produced finding Y".to_string(),
                weight: 1.0,
            },
            DiffOp::AddEdge {
                id: None,
                source_id: "fnd_y".to_string(),
                target_id: "prob_z".to_string(),
                kind: EdgeKind::RelatesTo,
                rationale: "Connects to grokking phase transition".to_string(),
                weight: 0.75,
            },
        ],
    };

    let outcome = store.commit_diff(&proposal).unwrap();
    assert!(outcome.ok);
    assert!(outcome.validation.errors.is_empty());
    let commit = outcome.commit.unwrap();
    assert!(commit.signature.is_some());
    assert_eq!(commit.signature.unwrap().algorithm, "ml-dsa-65");
}

#[test]
fn test2_r2_blocks_surviving_on_fatal_challenge_until_resolved() {
    let dir = TempDir::new().unwrap();
    let mut store = ScienceStore::init(dir.path()).unwrap();

    let setup = DiffProposal {
        author: "agent-a".to_string(),
        author_kind: AuthorKind::Agent,
        message: "Setup conjecture, supporting finding, and fatal criticism".to_string(),
        operations: vec![
            simple_unit("proc_1", UnitKind::Procedure, "Benchmark run", "Protocol", Some(UnitStatus::Active), "physics"),
            simple_unit("fnd_1", UnitKind::Finding, "Positive signal", "3 sigma", Some(UnitStatus::Active), "physics"),
            DiffOp::AddUnit {
                id: Some("exp_1".to_string()),
                kind: UnitKind::Explanation,
                title: "Conjecture E1".to_string(),
                body: "Proposed mechanism".to_string(),
                status: Some(UnitStatus::Conjecture),
                domain: "physics".to_string(),
                tags: BTreeSet::new(),
                scope: Some("Low energy".to_string()),
                assumptions: vec!["Isotropic medium".to_string()],
                forbids: vec!["Signal disappears under shield".to_string()],
                criticism_severity: None,
                measurements: vec![],
                artifacts: vec![],
                sources: vec![],
                metadata: BTreeMap::new(),
            },
            DiffOp::AddUnit {
                id: Some("crit_1".to_string()),
                kind: UnitKind::Criticism,
                title: "Unshielded EMI artifact".to_string(),
                body: "Fatal confounder".to_string(),
                status: Some(UnitStatus::Active),
                domain: "physics".to_string(),
                tags: BTreeSet::new(),
                scope: None,
                assumptions: vec![],
                forbids: vec![],
                criticism_severity: Some(CriticismSeverity::Fatal),
                measurements: vec![],
                artifacts: vec![],
                sources: vec![],
                metadata: BTreeMap::new(),
            },
            DiffOp::AddEdge {
                id: None,
                source_id: "proc_1".to_string(),
                target_id: "fnd_1".to_string(),
                kind: EdgeKind::Produced,
                rationale: "Run".to_string(),
                weight: 1.0,
            },
            DiffOp::AddEdge {
                id: None,
                source_id: "fnd_1".to_string(),
                target_id: "exp_1".to_string(),
                kind: EdgeKind::Supports,
                rationale: "Matches prediction".to_string(),
                weight: 0.9,
            },
            DiffOp::AddEdge {
                id: None,
                source_id: "crit_1".to_string(),
                target_id: "exp_1".to_string(),
                kind: EdgeKind::Challenges,
                rationale: "Possible EMI".to_string(),
                weight: 1.0,
            },
        ],
    };
    assert!(store.commit_diff(&setup).unwrap().ok);

    let blocked = DiffProposal {
        author: "agent-a".to_string(),
        author_kind: AuthorKind::Agent,
        message: "Premature surviving claim".to_string(),
        operations: vec![DiffOp::UpdateUnit {
            id: "exp_1".to_string(),
            title: None,
            body: None,
            status: Some(UnitStatus::Surviving),
            domain: None,
            tags: None,
            scope: None,
            assumptions: None,
            forbids: None,
            criticism_severity: None,
            measurements: None,
            artifacts: None,
            sources: None,
            metadata: None,
        }],
    };
    let bad = store.commit_diff(&blocked).unwrap();
    assert!(!bad.ok);
    assert!(bad
        .validation
        .errors
        .iter()
        .any(|e| e.rule_id == "R2_SURVIVING_NO_UNRESOLVED_CHALLENGE"));

    let resolved = DiffProposal {
        author: "agent-a".to_string(),
        author_kind: AuthorKind::Agent,
        message: "Resolve EMI criticism and promote".to_string(),
        operations: vec![
            simple_unit(
                "proc_shielded",
                UnitKind::Procedure,
                "Faraday-shielded control",
                "Eliminates EMI",
                Some(UnitStatus::Active),
                "physics",
            ),
            DiffOp::AddEdge {
                id: None,
                source_id: "proc_shielded".to_string(),
                target_id: "crit_1".to_string(),
                kind: EdgeKind::Resolves,
                rationale: "Signal persists under shielding".to_string(),
                weight: 1.0,
            },
            DiffOp::UpdateUnit {
                id: "exp_1".to_string(),
                title: None,
                body: None,
                status: Some(UnitStatus::Surviving),
                domain: None,
                tags: None,
                scope: None,
                assumptions: None,
                forbids: None,
                criticism_severity: None,
                measurements: None,
                artifacts: None,
                sources: None,
                metadata: None,
            },
        ],
    };
    assert!(store.commit_diff(&resolved).unwrap().ok);
}

#[test]
fn test3_r3_and_domain_policy_enforcement() {
    let dir = TempDir::new().unwrap();
    let mut store = ScienceStore::init(dir.path()).unwrap();

    // R3 blocks untested surviving explanation
    let untested = DiffProposal {
        author: "agent-b".to_string(),
        author_kind: AuthorKind::Agent,
        message: "Untested surviving theory".to_string(),
        operations: vec![simple_unit(
            "exp_u",
            UnitKind::Explanation,
            "Untested theory",
            "No support",
            Some(UnitStatus::Surviving),
            "cosmology",
        )],
    };
    let res = store.commit_diff(&untested).unwrap();
    assert!(!res.ok);
    assert!(res
        .validation
        .errors
        .iter()
        .any(|e| e.rule_id == "R3_SURVIVING_REQUIRES_TEST"));

    // Custom domain policy requires measurements for findings in metrology
    store
        .set_domain_policy(&DomainPolicy {
            domain: "metrology".to_string(),
            require_measurements_for_findings: true,
            require_artifacts_for_procedures: false,
            require_forbids_for_surviving: true,
        })
        .unwrap();

    let no_meas = DiffProposal {
        author: "agent-b".to_string(),
        author_kind: AuthorKind::Agent,
        message: "Finding without measurements".to_string(),
        operations: vec![simple_unit(
            "fnd_m",
            UnitKind::Finding,
            "Qualitative observation",
            "Missing numbers",
            Some(UnitStatus::Active),
            "metrology",
        )],
    };
    let bad_policy = store.commit_diff(&no_meas).unwrap();
    assert!(!bad_policy.ok);
    assert!(bad_policy
        .validation
        .errors
        .iter()
        .any(|e| e.rule_id == "R5_PROVENANCE_LINT"));
}

#[test]
fn test4_r6_downstream_impact_and_fts5_search() {
    let dir = TempDir::new().unwrap();
    let mut store = ScienceStore::init(dir.path()).unwrap();

    let init_prop = DiffProposal {
        author: "agent-c".to_string(),
        author_kind: AuthorKind::Agent,
        message: "Add conjecture and dependent protocol".to_string(),
        operations: vec![
            simple_unit(
                "exp_vague",
                UnitKind::Explanation,
                "Quantum tunneling catalytic model",
                "Missing forbids and scope",
                Some(UnitStatus::Conjecture),
                "chemistry",
            ),
            simple_unit(
                "proc_dep",
                UnitKind::Procedure,
                "Isotope kinetic assay",
                "Depends on tunneling hypothesis",
                Some(UnitStatus::Active),
                "chemistry",
            ),
            DiffOp::AddEdge {
                id: None,
                source_id: "proc_dep".to_string(),
                target_id: "exp_vague".to_string(),
                kind: EdgeKind::DependsOn,
                rationale: "Relies on hypothesis".to_string(),
                weight: 1.0,
            },
        ],
    };
    let r1 = store.commit_diff(&init_prop).unwrap();
    assert!(r1.ok);
    assert!(r1
        .validation
        .warnings
        .iter()
        .any(|w| w.rule_id == "R4_HARD_TO_VARY_LINT"));

    // FTS5 search with punctuation & pagination
    let fts = store
        .query(&QueryFilter {
            search: Some("tunneling".to_string()),
            limit: Some(10),
            offset: Some(0),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(fts.units.len(), 2);

    // Degrade exp_vague -> R6 warning on proc_dep
    let degrade = DiffProposal {
        author: "agent-c".to_string(),
        author_kind: AuthorKind::Agent,
        message: "Contested tunneling model".to_string(),
        operations: vec![DiffOp::UpdateUnit {
            id: "exp_vague".to_string(),
            title: None,
            body: None,
            status: Some(UnitStatus::Contested),
            domain: None,
            tags: None,
            scope: None,
            assumptions: None,
            forbids: None,
            criticism_severity: None,
            measurements: None,
            artifacts: None,
            sources: None,
            metadata: None,
        }],
    };
    let r2 = store.commit_diff(&degrade).unwrap();
    assert!(r2.ok);
    assert!(r2
        .validation
        .warnings
        .iter()
        .any(|w| w.rule_id == "R6_IMPACT_PROPAGATION" && w.target_id.as_deref() == Some("proc_dep")));

    let detail = store.get_unit_detail("exp_vague").unwrap().unwrap();
    assert_eq!(detail.downstream_dependents.len(), 1);
    assert_eq!(detail.downstream_dependents[0].id, "proc_dep");
}

#[test]
fn test5_pq_mldsa65_signature_and_tamper_detection() {
    let dir = TempDir::new().unwrap();
    let mut store = ScienceStore::init(dir.path()).unwrap();

    let prop = DiffProposal {
        author: "alice".to_string(),
        author_kind: AuthorKind::Human,
        message: "Signed PQ commit".to_string(),
        operations: vec![simple_unit(
            "prob_1",
            UnitKind::Problem,
            "Quantum decoherence scaling",
            "How fast does coherence decay?",
            Some(UnitStatus::Active),
            "quantum-foundations",
        )],
    };
    let res = store.commit_diff(&prop).unwrap();
    assert!(res.ok);

    let report = store.verify_integrity().unwrap();
    assert!(report.ok, "errors: {:?}", report.errors);
    assert_eq!(report.commits_verified, 1);
    assert_eq!(report.signatures_verified, 1);

    // Tamper with 1 byte inside signature_hex in the commit object on disk
    let head = store.head().unwrap().unwrap();
    let obj_path = dir
        .path()
        .join(".scios")
        .join("objects")
        .join(&head[..2])
        .join(format!("{head}.json"));
    let mut val: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&obj_path).unwrap()).unwrap();
    let sig_hex = val["signature"]["signature_hex"].as_str().unwrap().to_string();
    let flipped = if sig_hex.starts_with('a') {
        format!("b{}", &sig_hex[1..])
    } else {
        format!("a{}", &sig_hex[1..])
    };
    val["signature"]["signature_hex"] = serde_json::Value::String(flipped);
    fs::write(&obj_path, serde_json::to_string_pretty(&val).unwrap()).unwrap();

    let tampered_report = store.verify_integrity().unwrap();
    assert!(!tampered_report.ok);
    assert!(tampered_report
        .errors
        .iter()
        .any(|e| e.contains("ML-DSA-65 signature invalid")));
}

#[test]
fn test6_federated_sync_export_and_import_and_dossier() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();

    let mut store_a = ScienceStore::init(dir_a.path()).unwrap();
    let mut store_b = ScienceStore::init(dir_b.path()).unwrap();

    let p1 = DiffProposal {
        author: "lab-a".to_string(),
        author_kind: AuthorKind::Human,
        message: "Commit 1 in lab A".to_string(),
        operations: vec![
            simple_unit(
                "proc_a",
                UnitKind::Procedure,
                "C60 interferometry",
                "Talbot-Lau setup",
                Some(UnitStatus::Active),
                "quantum-foundations",
            ),
            simple_unit(
                "fnd_a",
                UnitKind::Finding,
                "Fringe decay matches decoherence",
                "No spontaneous collapse",
                Some(UnitStatus::Active),
                "quantum-foundations",
            ),
            DiffOp::AddEdge {
                id: Some("edg_a1".to_string()),
                source_id: "proc_a".to_string(),
                target_id: "fnd_a".to_string(),
                kind: EdgeKind::Produced,
                rationale: "Measured fringes".to_string(),
                weight: 1.0,
            },
        ],
    };
    assert!(store_a.commit_diff(&p1).unwrap().ok);

    let bundle = store_a.export_bundle(None).unwrap();
    assert_eq!(bundle.commits.len(), 1);

    let import_res = store_b.import_bundle(&bundle).unwrap();
    assert!(import_res.ok);
    assert_eq!(import_res.imported_commits, 1);

    let verify_b = store_b.verify_integrity().unwrap();
    assert!(verify_b.ok, "errors: {:?}", verify_b.errors);
    assert_eq!(verify_b.commits_verified, 1);
    assert_eq!(verify_b.signatures_verified, 1);

    let dossier = store_b.dossier("quantum-foundations").unwrap();
    assert_eq!(dossier.findings.len(), 1);

    let probs = store_b.problem_situations().unwrap();
    assert!(probs
        .iter()
        .any(|p| p.kind == ProblemKind::UnexplainedFinding));
}

#[test]
fn test7_natural_language_fts_and_subgraph_brief_and_frontier() {
    let dir = TempDir::new().unwrap();
    let mut store = ScienceStore::init(dir.path()).unwrap();

    let mut lk_tags = BTreeSet::new();
    lk_tags.insert("lk-99".to_string());
    lk_tags.insert("diamagnetism".to_string());

    let p = DiffProposal {
        author: "lab-cm".to_string(),
        author_kind: AuthorKind::Human,
        message: "Add LK-99 negative replication, TBG explanation, and open question".to_string(),
        operations: vec![
            simple_unit(
                "proc_lk",
                UnitKind::Procedure,
                "SQUID magnetometry on LK-99",
                "Measured magnetization across 2K..400K.",
                Some(UnitStatus::Active),
                "general",
            ),
            DiffOp::AddUnit {
                id: Some("fnd_lk".to_string()),
                kind: UnitKind::Finding,
                title: "Phase-pure LK-99 does not superconduct; Cu2S causes resistivity drop"
                    .to_string(),
                body: "Insulating transport with zero Meissner diamagnetism.".to_string(),
                status: Some(UnitStatus::Active),
                domain: "general".to_string(),
                tags: lk_tags.clone(),
                scope: None,
                assumptions: vec![],
                forbids: vec![],
                criticism_severity: None,
                measurements: vec![Measurement {
                    metric: "room_temp_resistivity".to_string(),
                    value: 1_000_000.0,
                    uncertainty: None,
                    unit: "Ohm*cm".to_string(),
                    conditions: Some("300K".to_string()),
                }],
                artifacts: vec![],
                sources: vec![],
                metadata: BTreeMap::new(),
            },
            DiffOp::AddEdge {
                id: Some("edg_proc_lk".to_string()),
                source_id: "proc_lk".to_string(),
                target_id: "fnd_lk".to_string(),
                kind: EdgeKind::Produced,
                rationale: "SQUID measurement produced negative replication".to_string(),
                weight: 1.0,
            },
            DiffOp::AddUnit {
                id: Some("exp_cu2s".to_string()),
                kind: UnitKind::Explanation,
                title: "Cu2S structural transition mimics superconducting drop in impure LK-99"
                    .to_string(),
                body: "Cu2S undergoes a structural transition near 380K.".to_string(),
                status: Some(UnitStatus::Surviving),
                domain: "general".to_string(),
                tags: lk_tags,
                scope: Some("Copper-doped lead apatite".to_string()),
                assumptions: vec!["Cu2S impurity phase present".to_string()],
                forbids: vec!["Zero resistivity in pure crystal".to_string()],
                criticism_severity: None,
                measurements: vec![],
                artifacts: vec![],
                sources: vec![],
                metadata: BTreeMap::new(),
            },
            DiffOp::AddEdge {
                id: Some("edg_lk_sup".to_string()),
                source_id: "fnd_lk".to_string(),
                target_id: "exp_cu2s".to_string(),
                kind: EdgeKind::Supports,
                rationale: "Insulating pure phase confirms Cu2S artifact".to_string(),
                weight: 1.0,
            },
            DiffOp::AddUnit {
                id: Some("crit_lk".to_string()),
                kind: UnitKind::Criticism,
                title: "Residual trace strain sensitivity check".to_string(),
                body: "Needs hydrostatic pressure sweep to check trace filamentary paths.".to_string(),
                status: Some(UnitStatus::Active),
                domain: "general".to_string(),
                tags: BTreeSet::new(),
                scope: None,
                assumptions: vec![],
                forbids: vec![],
                criticism_severity: Some(CriticismSeverity::Minor),
                measurements: vec![],
                artifacts: vec![],
                sources: vec![],
                metadata: BTreeMap::new(),
            },
            DiffOp::AddEdge {
                id: Some("edg_crit_lk".to_string()),
                source_id: "crit_lk".to_string(),
                target_id: "exp_cu2s".to_string(),
                kind: EdgeKind::Challenges,
                rationale: "Check high-pressure behavior".to_string(),
                weight: 0.7,
            },
            simple_unit(
                "prob_lk",
                UnitKind::Problem,
                "Can clean doping ever stabilize flat bands in apatite lattices?",
                "Open question for stoichiometric variants.",
                Some(UnitStatus::Active),
                "general",
            ),
            DiffOp::AddUnit {
                id: Some("fnd_orphan".to_string()),
                kind: UnitKind::Finding,
                title: "Anomalous Hall plateau observed in unannealed flake".to_string(),
                body: "Not yet explained by existing models.".to_string(),
                status: Some(UnitStatus::Active),
                domain: "general".to_string(),
                tags: BTreeSet::new(),
                scope: None,
                assumptions: vec![],
                forbids: vec![],
                criticism_severity: None,
                measurements: vec![],
                artifacts: vec![],
                sources: vec![],
                metadata: BTreeMap::new(),
            },
        ],
    };
    let out = store.commit_diff(&p).unwrap();
    assert!(out.ok, "errors: {:?}", out.validation.errors);

    // Natural-language question with stop words should hit via FTS5 BM25
    let nl = store
        .query(&QueryFilter {
            search: Some("Does LK-99 superconduct?".to_string()),
            ..Default::default()
        })
        .unwrap();
    assert!(!nl.units.is_empty());
    assert!(nl.units.iter().any(|u| u.id == "fnd_lk"));

    // Dynamic brief around natural-language query expands 1-hop neighbors
    let brief_q = store.brief(Some("Does LK-99 superconduct?"), None, 1).unwrap();
    assert_eq!(brief_q.label, "Does LK-99 superconduct?");
    assert!(brief_q.total_units >= 3);
    assert!(brief_q
        .surviving_explanations
        .iter()
        .any(|e| e.id == "exp_cu2s"));
    assert!(brief_q.findings.iter().any(|f| f.id == "fnd_lk"));
    assert!(brief_q.tags.contains(&"lk-99".to_string()));

    // Focal brief around specific unit sets focus_unit and adjacent_bridges
    let brief_u = store.brief(None, Some("exp_cu2s"), 1).unwrap();
    assert_eq!(
        brief_u.focus_unit.as_ref().map(|u| u.id.as_str()),
        Some("exp_cu2s")
    );
    assert!(!brief_u.adjacent_bridges.is_empty());
    assert!(!brief_u.debates.is_empty());

    // Frontier aggregates debates, open problems, unexplained findings, and commits
    let frontier = store.frontier(10).unwrap();
    assert_eq!(frontier.counts.active_debates, 1);
    assert!(frontier.counts.open_problems >= 2);
    assert_eq!(frontier.counts.total_commits, 1);
    assert!(frontier
        .open_problems
        .iter()
        .any(|p| p.id == "prob_lk" && p.reason == "open_problem"));
    assert!(frontier
        .open_problems
        .iter()
        .any(|p| p.id == "fnd_orphan" && p.reason == "unexplained_finding"));
}

#[test]
fn test8_sources_fts_lookup_and_contributor_pq_signing() {
    let dir = TempDir::new().unwrap();
    let mut store = ScienceStore::init(dir.path()).unwrap();

    // Register a researcher with dedicated ML-DSA-65 keypair and bearer token
    let reg = store
        .register_contributor(
            "feynman-lab",
            AuthorKind::Human,
            Some("Caltech Physics"),
            Some("0000-0002-1825-0097"),
        )
        .unwrap();
    assert!(reg.api_token.starts_with("scios_tok_"));
    assert_eq!(reg.contributor.handle, "feynman-lab");

    // Duplicate handle registration must be rejected
    assert!(store
        .register_contributor("feynman-lab", AuthorKind::Human, None, None)
        .is_err());

    // Token auth succeeds for valid token, fails for bogus token
    let authed = store.authenticate_token(&reg.api_token).unwrap().unwrap();
    assert_eq!(authed.key_id, reg.contributor.key_id);
    assert!(store.authenticate_token("scios_tok_deadbeef").unwrap().is_none());

    // Commit a finding citing an arXiv paper using the contributor's keypair (spoofed author ignored)
    let prop = DiffProposal {
        author: "spoofed-author".to_string(),
        author_kind: AuthorKind::Agent,
        message: "Independent single-crystal replication".to_string(),
        operations: vec![DiffOp::AddUnit {
            id: Some("fnd_lk_sc".to_string()),
            kind: UnitKind::Finding,
            title: "Pure Pb9Cu(PO4)6O4 single crystal is insulating".to_string(),
            body: "No Meissner effect or zero resistance observed down to 2 K.".to_string(),
            status: Some(UnitStatus::Active),
            domain: "condensed-matter".to_string(),
            tags: ["lk-99".to_string(), "negative-result".to_string()]
                .into_iter()
                .collect(),
            scope: None,
            assumptions: vec![],
            forbids: vec![],
            criticism_severity: None,
            measurements: vec![Measurement {
                metric: "transition_temp_k".to_string(),
                value: 0.0,
                uncertainty: Some(0.1),
                unit: "K".to_string(),
                conditions: Some("single crystal, SQUID".to_string()),
            }],
            artifacts: vec![],
            sources: vec![SourceRef {
                scheme: "arxiv".to_string(),
                id: "2307.12008".to_string(),
                title: Some("The First Room-Temperature Ambient-Pressure Superconductor".to_string()),
                url: Some("https://arxiv.org/abs/2307.12008".to_string()),
            }],
            metadata: BTreeMap::new(),
        }],
    };
    let out = store.commit_diff_as(&prop, Some("feynman-lab")).unwrap();
    assert!(out.ok, "errors: {:?}", out.validation.errors);
    let commit = out.commit.unwrap();
    assert_eq!(commit.author, "feynman-lab");
    assert_eq!(commit.author_kind, AuthorKind::Human);
    assert_eq!(commit.signature.unwrap().key_id, reg.contributor.key_id);

    // Source lookup strips URL & version suffix cleanly
    let brief = store
        .lookup_source("https://arxiv.org/abs/2307.12008v2", 1)
        .unwrap();
    assert_eq!(brief.findings.len(), 1);
    assert_eq!(brief.findings[0].id, "fnd_lk_sc");
    assert_eq!(brief.sources.len(), 1);
    assert_eq!(brief.sources[0].scheme, "arxiv");

    // FTS5 finds unit by arXiv ID too
    let fts = store
        .query(&QueryFilter {
            search: Some("2307.12008".to_string()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(fts.units.len(), 1);

    // Merkle DAG & ML-DSA-65 signature integrity passes
    let report = store.verify_integrity().unwrap();
    assert!(report.ok, "errors: {:?}", report.errors);
    assert_eq!(report.signatures_verified, 1);
}

use super::*;
use scios_core::*;
use serde_json::json;
use tempfile::TempDir;

struct Lab {
    _dir: TempDir,
    store: ScienceStore,
}

impl std::ops::Deref for Lab {
    type Target = ScienceStore;
    fn deref(&self) -> &ScienceStore {
        &self.store
    }
}
impl std::ops::DerefMut for Lab {
    fn deref_mut(&mut self) -> &mut ScienceStore {
        &mut self.store
    }
}

fn lab() -> Lab {
    let dir = tempfile::tempdir().unwrap();
    let store = ScienceStore::init(dir.path()).unwrap();
    Lab { _dir: dir, store }
}

fn proposal(author: &str, operations: Vec<DiffOp>) -> DiffProposal {
    DiffProposal { author: author.into(), author_kind: AuthorKind::Human, message: "test".into(), operations }
}

fn unit(kind: UnitKind, slug: &str) -> DiffOp {
    let mut c = UnitContent::new(slug, format!("body of {slug}"));
    match kind {
        UnitKind::Explanation => c.forbids = vec!["the opposite".into()],
        UnitKind::Review => {
            c.review = Some(ReviewReport {
                verdict: ReviewVerdict::Sound,
                checked: [ReviewAspect::Methods].into(),
                competing_interests: "none".into(),
            })
        }
        _ => {}
    }
    DiffOp::add_unit(slug, kind, c)
}

fn edge(source: &str, kind: EdgeKind, target: &str) -> DiffOp {
    DiffOp::add_edge(source, kind, target, "because")
}

fn measured(slug: &str, value: f64, sigma: f64) -> DiffOp {
    let mut c = UnitContent::new(slug, "body");
    c.measurements = vec![Measurement {
        metric: "tc".into(),
        value,
        uncertainty: Some(sigma),
        unit: "K".into(),
        subject: Some("sample".into()),
        ..Default::default()
    }];
    DiffOp::add_unit(slug, UnitKind::Finding, c)
}

fn ok(lab: &mut Lab, author: &str, operations: Vec<DiffOp>) -> CommitView {
    let out = lab.commit_diff(&proposal(author, operations)).unwrap();
    assert!(out.ok, "{author}: {:?}", out.validation.errors);
    let commit = out.commit.unwrap();
    assert_eq!(commit.not_applied, None);
    commit
}

fn refused(lab: &mut Lab, author: &str, operations: Vec<DiffOp>) -> String {
    let out = lab.commit_diff(&proposal(author, operations)).unwrap();
    assert!(!out.ok, "should have been refused");
    index::describe(&out.validation.errors)
}

fn get(lab: &Lab, id: &str) -> Unit {
    lab.get_unit(id).unwrap().unwrap_or_else(|| panic!("no unit {id}"))
}

fn verified(lab: &Lab) {
    let report = lab.verify_integrity().unwrap();
    assert!(report.ok, "{:?}", report.errors);
}

/// alice's explanation with one supporting finding.
fn surviving(lab: &mut Lab) {
    ok(lab, "alice", vec![
        unit(UnitKind::Explanation, "theory"),
        measured("support", 10.0, 1.0),
        edge("support", EdgeKind::Supports, "theory"),
    ]);
    assert_eq!(get(lab, "theory").status, UnitStatus::Surviving);
}

// ── The holes found in review ───────────────────────────────────────────

#[test]
fn contradicting_evidence_is_accepted_and_changes_the_status() {
    let mut lab = lab();
    surviving(&mut lab);
    ok(&mut lab, "bob", vec![measured("counter", 50.0, 1.0), edge("counter", EdgeKind::Challenges, "theory")]);
    assert_eq!(get(&lab, "theory").status, UnitStatus::Contested);

    // One finding contests. A finding someone else reproduced refutes.
    ok(&mut lab, "carol", vec![measured("again", 50.5, 1.0), edge("again", EdgeKind::Replicates, "counter")]);
    assert_eq!(get(&lab, "counter").evidence, EvidenceLevel::Reproduced);
    assert_eq!(get(&lab, "theory").status, UnitStatus::Refuted);
    verified(&lab);
}

#[test]
fn nobody_can_set_a_status() {
    let errors = parse_proposal(json!({
        "author": "mallory", "message": "crown it",
        "operations": [{"op": "update_unit", "id": "theory", "status": "refuted"}]
    }))
    .unwrap_err();
    assert_eq!(errors[0].rule_id, "R3_STATUS_IS_COMPUTED");
}

#[test]
fn only_the_author_edits_and_only_the_linker_unlinks() {
    let mut lab = lab();
    surviving(&mut lab);
    let patch = UnitPatch { body: Some("rewritten".into()), ..Default::default() };
    let update = |id: &str| DiffOp::UpdateUnit { id: id.into(), patch: Box::new(patch.clone()) };
    assert!(refused(&mut lab, "mallory", vec![update("theory")]).contains("belongs to alice"));
    assert!(refused(&mut lab, "mallory", vec![DiffOp::Retract { id: "theory".into(), reason: "x".into() }]).contains("R2"));

    ok(&mut lab, "bob", vec![unit(UnitKind::Criticism, "crit"), edge("crit", EdgeKind::Challenges, "theory")]);
    let link = lab.links_to(&get(&lab, "theory").id, EdgeKind::Challenges).unwrap()[0].id.clone();
    assert!(refused(&mut lab, "alice", vec![DiffOp::RemoveEdge { id: link.clone() }]).contains("made by bob"));

    // The author can't declare the objection answered either.
    ok(&mut lab, "alice", vec![unit(UnitKind::Explanation, "reply"), edge("reply", EdgeKind::Resolves, "crit")]);
    assert_eq!(get(&lab, "theory").status, UnitStatus::Contested);
    // The critic can.
    ok(&mut lab, "bob", vec![edge("reply", EdgeKind::Resolves, "crit")]);
    assert_eq!(get(&lab, "theory").status, UnitStatus::Surviving);
    assert_eq!(get(&lab, "crit").status, UnitStatus::Resolved);

    ok(&mut lab, "alice", vec![update("theory")]);
    assert_eq!(get(&lab, "theory").version, 2);
    let history = lab.history("theory").unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[1].unit.body, "body of theory");
}

#[test]
fn withdrawing_support_withdraws_the_status() {
    let mut lab = lab();
    surviving(&mut lab);
    ok(&mut lab, "alice", vec![DiffOp::Retract { id: "support".into(), reason: "bad calibration".into() }]);
    let support = get(&lab, "support");
    assert_eq!((support.status, support.evidence), (UnitStatus::Retracted, EvidenceLevel::Retracted));
    assert_eq!(get(&lab, "theory").status, UnitStatus::Conjecture);
    assert!(refused(&mut lab, "alice", vec![DiffOp::Retract { id: "support".into(), reason: "again".into() }]).contains("retracted"));
}

#[test]
fn import_rejects_unsigned_forged_and_tampered_commits() {
    let mut a = lab();
    surviving(&mut a);
    let good = a.export_bundle(None, 100).unwrap();
    let mallory = generate_keypair().unwrap();

    let try_import = |change: &dyn Fn(&mut SignedCommit)| {
        let mut b = lab();
        let mut bundle = good.clone();
        change(&mut bundle.commits[0]);
        let err = b.import_bundle(&bundle).unwrap_err().to_string();
        assert_eq!(b.status().unwrap().commits, 0);
        verified(&b);
        err
    };
    assert!(try_import(&|c| c.signature.signature_hex = String::new()).contains("bad signature"));
    assert!(try_import(&|c| c.payload = c.payload.replace("alice", "mallo")).contains("doesn't match its hash"));
    // Someone else's name and key ID, signed with mallory's key.
    assert!(try_import(&|c| *c = sign_payload(&c.payload, &mallory).unwrap()).contains("different key"));
    // Correctly signed, with a field other nodes would silently drop.
    assert!(try_import(&|c| {
        let mut p: serde_json::Value = serde_json::from_str(&c.payload).unwrap();
        p["author_key"] = json!(mallory.key_id);
        p["operations"][0]["status"] = json!("surviving");
        *c = sign_payload(&p.to_string(), &mallory).unwrap();
    })
    .contains("R3"));
    assert!(try_import(&|c| {
        let mut p: serde_json::Value = serde_json::from_str(&c.payload).unwrap();
        p["author_key"] = json!(mallory.key_id);
        p["created_at"] = json!("2199-01-01T00:00:00.000000Z");
        *c = sign_payload(&p.to_string(), &mallory).unwrap();
    })
    .contains("future"));
}

#[test]
fn a_signed_commit_that_breaks_a_rule_is_kept_but_has_no_effect() {
    let mut lab = lab();
    surviving(&mut lab);
    let mallory = generate_keypair().unwrap();
    let theory = get(&lab, "theory");
    let payload = CommitPayload {
        format: FORMAT_VERSION,
        parents: lab.heads().unwrap(),
        author: "alice".into(),
        author_key: mallory.key_id.clone(),
        author_kind: AuthorKind::Human,
        message: "steal".into(),
        operations: vec![DiffOp::Retract { id: theory.id.clone(), reason: "gone".into() }],
        created_at: now(),
    };
    let commit = sign_payload(&serde_json::to_string(&payload).unwrap(), &mallory).unwrap();
    assert!(!lab.submit_commit(&commit).unwrap().ok);
    let report = lab.import_bundle(&SyncBundle { commits: vec![commit.clone()], ..Default::default() }).unwrap();
    assert_eq!(report.not_applied, vec![commit.id.clone()]);
    assert!(lab.get_commit(&commit.id).unwrap().unwrap().not_applied.unwrap().contains("R2"));
    assert_eq!(get(&lab, "theory"), theory);
    verified(&lab);
    // Two keys now use one handle, and both records say so.
    assert!(lab.contributor("alice").unwrap_err().to_string().contains("several keys"));
}

#[test]
fn diverged_labs_converge() {
    let (mut a, mut b) = (lab(), lab());
    surviving(&mut a);
    b.import_bundle(&a.export_bundle(None, 100).unwrap()).unwrap();
    // The same person edits on both nodes, and two people pick the same name.
    let alice = a.local_identity("alice").unwrap().unwrap();
    b.save_identity(&alice).unwrap();
    let edit = |text: &str| DiffOp::UpdateUnit {
        id: "theory".into(),
        patch: Box::new(UnitPatch { body: Some(text.into()), ..Default::default() }),
    };
    ok(&mut a, "alice", vec![edit("version from A")]);
    ok(&mut a, "bob", vec![unit(UnitKind::Finding, "same_name")]);
    ok(&mut b, "alice", vec![edit("version from B")]);
    ok(&mut b, "carol", vec![unit(UnitKind::Finding, "same_name"), edge("same_name", EdgeKind::Challenges, "theory")]);

    let (from_a, from_b) = (a.export_bundle(None, 100).unwrap(), b.export_bundle(None, 100).unwrap());
    b.import_bundle(&from_a).unwrap();
    a.import_bundle(&from_b).unwrap();
    assert_eq!(a.snapshot().unwrap(), b.snapshot().unwrap());
    assert_eq!(a.heads().unwrap(), b.heads().unwrap());
    assert_eq!(a.heads().unwrap().len(), 2);
    assert_eq!(get(&a, "theory").version, 3);
    assert_eq!(get(&a, "theory").body, "version from B");
    assert!(a.get_unit("same_name").unwrap_err().to_string().contains("ambiguous"));
    // The next commit joins the branches.
    ok(&mut a, "bob", vec![unit(UnitKind::Finding, "later")]);
    assert_eq!(a.heads().unwrap().len(), 1);
    verified(&a);
    verified(&b);
}

#[test]
fn export_is_paged_and_order_safe() {
    let mut a = lab();
    for i in 0..7 {
        ok(&mut a, "alice", vec![unit(UnitKind::Finding, &format!("f{i}"))]);
    }
    let mut b = lab();
    let mut since: Option<String> = None;
    let mut pages = 0;
    loop {
        let page = a.export_bundle(since.as_deref(), 3).unwrap();
        b.import_bundle(&page).unwrap();
        pages += 1;
        since = page.next;
        if since.is_none() {
            break;
        }
    }
    assert_eq!(pages, 3);
    assert_eq!(a.snapshot().unwrap(), b.snapshot().unwrap());
    let last = a.export_bundle(Some(&a.list_commits(2).unwrap()[1].id), 3).unwrap();
    let mut c = lab();
    assert!(c.import_bundle(&last).unwrap_err().to_string().contains("not here"));
    // A rebuilt node must still export parents first.
    b.rebuild().unwrap();
    c.import_bundle(&b.export_bundle(None, 100).unwrap()).unwrap();
    assert_eq!(a.snapshot().unwrap(), c.snapshot().unwrap());
}

#[test]
fn a_lost_index_is_rebuilt_and_tampering_is_found() {
    let mut lab = lab();
    surviving(&mut lab);
    let before = lab.snapshot().unwrap();
    let received = lab.list_commits(1).unwrap()[0].received_at.clone();
    let root = lab.root().to_path_buf();
    lab.store = ScienceStore::init(tempfile::tempdir().unwrap().path()).unwrap();
    for name in ["index.sqlite", "index.sqlite-wal", "index.sqlite-shm"] {
        let _ = fs::remove_file(root.join(".scios").join(name));
    }
    let mut store = ScienceStore::open(&root).unwrap();
    assert_eq!(store.snapshot().unwrap(), before);
    assert_eq!(store.list_commits(1).unwrap()[0].received_at, received);
    assert!(store.verify_integrity().unwrap().ok);

    // Someone edits the database directly.
    store.conn.execute("UPDATE units SET data = replace(data, 'body of theory', 'forged')", []).unwrap();
    let report = store.verify_integrity().unwrap();
    assert!(!report.ok && report.errors[0].contains("doesn't match the signed log"), "{:?}", report.errors);
    store.rebuild().unwrap();
    assert_eq!(store.snapshot().unwrap(), before);

    // Someone edits a commit file.
    let path = hash_dir(&store.dir.join("commits"), &store.heads().unwrap()[0]);
    let text = fs::read_to_string(&path).unwrap().replace("body of theory", "forged");
    fs::write(&path, text).unwrap();
    assert!(!store.verify_integrity().unwrap().ok);
    assert!(store.rebuild().is_err());
}

#[test]
fn old_repositories_get_a_clear_error() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join(".scios/objects")).unwrap();
    assert!(matches!(ScienceStore::open(dir.path()), Err(StoreError::OldFormat(_))));
}

// ── Review, replication and trust ───────────────────────────────────────

#[test]
fn reviews_count_only_when_independent_current_and_disinterested() {
    let mut lab = lab();
    surviving(&mut lab);
    let review = |slug: &str, interests: &str| {
        let DiffOp::AddUnit { id, kind, mut content } = unit(UnitKind::Review, slug) else { unreachable!() };
        content.review.as_mut().unwrap().competing_interests = interests.into();
        DiffOp::AddUnit { id, kind, content }
    };
    assert!(refused(&mut lab, "alice", vec![unit(UnitKind::Review, "self"), edge("self", EdgeKind::Reviews, "support")]).contains("your own work"));

    ok(&mut lab, "bob", vec![review("r1", "co-author on an earlier paper"), edge("r1", EdgeKind::Reviews, "support")]);
    assert_eq!(get(&lab, "support").evidence, EvidenceLevel::Unreviewed);
    assert_eq!(get(&lab, "support").trust.uncounted_reviews, 1);

    ok(&mut lab, "carol", vec![review("r2", "none"), edge("r2", EdgeKind::Reviews, "support")]);
    assert_eq!(get(&lab, "support").evidence, EvidenceLevel::Reviewed);

    // Editing the claim returns it to the queue: nobody reviewed the new text.
    let patch = UnitPatch { body: Some("bolder claim".into()), ..Default::default() };
    ok(&mut lab, "alice", vec![DiffOp::UpdateUnit { id: "support".into(), patch: Box::new(patch) }]);
    assert_eq!(get(&lab, "support").evidence, EvidenceLevel::Unreviewed);
    let queue = lab.review_queue(None, 10).unwrap();
    assert!(queue.iter().any(|r| r.unit.title == "support" && r.reason.contains("earlier version")));

    // A shared affiliation, declared later, also removes independence.
    ok(&mut lab, "dave", vec![unit(UnitKind::Review, "r3"), edge("r3", EdgeKind::Reviews, "support")]);
    assert_eq!(get(&lab, "support").evidence, EvidenceLevel::Reviewed);
    for who in ["alice", "dave"] {
        let profile = Profile { affiliation: Some("Same Institute".into()), ..Default::default() };
        ok(&mut lab, who, vec![DiffOp::SetProfile { profile }]);
    }
    assert_eq!(get(&lab, "support").evidence, EvidenceLevel::Unreviewed);
    verified(&lab);
}

#[test]
fn an_agent_review_is_shown_but_is_not_a_persons_review() {
    let mut lab = lab();
    surviving(&mut lab);
    let mut p = proposal("reviewer-bot", vec![unit(UnitKind::Review, "r"), edge("r", EdgeKind::Reviews, "support")]);
    p.author_kind = AuthorKind::Agent;
    assert!(lab.commit_diff(&p).unwrap().ok);
    let support = get(&lab, "support");
    assert_eq!((support.evidence, support.trust.agent_reviews), (EvidenceLevel::Unreviewed, 1));
    // And an agent can't borrow a person's key on this machine.
    p.author = "alice".into();
    assert!(lab.commit_diff(&p).unwrap_err().to_string().contains("human identity"));
}

#[test]
fn numbers_decide_whether_a_replication_succeeded() {
    let mut lab = lab();
    surviving(&mut lab);
    let claim = |slug: &str, outcome| DiffOp::AddEdge {
        id: None,
        source_id: slug.into(),
        target_id: "support".into(),
        kind: EdgeKind::Replicates,
        rationale: String::new(),
        outcome: Some(outcome),
    };
    // bob says "reproduced", but his value is 28σ away.
    ok(&mut lab, "bob", vec![measured("rep", 50.0, 1.0), claim("rep", ReplicationOutcome::Reproduced)]);
    assert_eq!(get(&lab, "support").evidence, EvidenceLevel::Disputed);
    assert_eq!(get(&lab, "theory").status, UnitStatus::Conjecture);
    assert_eq!(lab.conflicts().unwrap().len(), 1);
    // alice can't replicate herself.
    let mut own = lab_with_support();
    ok(&mut own, "alice", vec![measured("rep", 10.0, 1.0), claim("rep", ReplicationOutcome::Reproduced)]);
    assert_eq!(get(&own, "support").evidence, EvidenceLevel::Unreviewed);
}

fn lab_with_support() -> Lab {
    let mut lab = lab();
    surviving(&mut lab);
    lab
}

#[test]
fn trust_roots_keep_sock_puppets_from_counting() {
    let mut lab = lab();
    surviving(&mut lab);
    let root = ok(&mut lab, "director", vec![unit(UnitKind::Finding, "x")]).payload.author_key;
    let carol = ok(&mut lab, "carol", vec![unit(UnitKind::Finding, "y")]).payload.author_key;
    ok(&mut lab, "sock", vec![unit(UnitKind::Review, "praise"), edge("praise", EdgeKind::Reviews, "support")]);
    assert_eq!(get(&lab, "support").evidence, EvidenceLevel::Reviewed);

    lab.update_config(|c| c.trust_roots = vec![root]).unwrap();
    assert_eq!(get(&lab, "support").evidence, EvidenceLevel::Unreviewed);
    // An untrusted objection is visible as a link but doesn't contest anything.
    ok(&mut lab, "sock", vec![unit(UnitKind::Criticism, "spam"), edge("spam", EdgeKind::Challenges, "theory")]);
    assert_ne!(get(&lab, "theory").status, UnitStatus::Contested);

    ok(&mut lab, "carol", vec![unit(UnitKind::Review, "real"), edge("real", EdgeKind::Reviews, "support")]);
    assert_eq!(get(&lab, "support").evidence, EvidenceLevel::Unreviewed);
    ok(&mut lab, "director", vec![DiffOp::Vouch { key_id: carol, statement: "colleague".into() }]);
    assert_eq!(get(&lab, "support").evidence, EvidenceLevel::Reviewed);
    verified(&lab);
}

#[test]
fn registration_needs_the_key_and_a_free_handle() {
    let mut lab = lab();
    surviving(&mut lab);
    let key = generate_keypair().unwrap();
    let sign = |handle: &str| Registration {
        handle: handle.into(),
        author_kind: AuthorKind::Human,
        signature: sign_digest(&registration_digest(handle, &key.key_id), &key).unwrap(),
    };
    let member = lab.register_member(&sign("newcomer")).unwrap();
    assert_eq!(member.key_id, key.key_id);
    assert_eq!(lab.register_member(&sign("newcomer")).unwrap(), member);
    assert!(lab.register_member(&sign("Alice")).unwrap_err().to_string().contains("another key"));
    let mut forged = sign("zoe");
    forged.handle = "someone-else".into();
    assert!(lab.register_member(&forged).is_err());
}

#[test]
fn extracted_claims_need_a_quote_and_a_check_before_they_count() {
    let mut lab = lab();
    let extracted = |quote: Option<&str>| {
        let DiffOp::AddUnit { id, kind, mut content } = measured("lit", 10.0, 1.0) else { unreachable!() };
        content.origin = Origin::Extracted;
        content.sources = vec![SourceRef {
            scheme: "arxiv".into(),
            id: "2307.12008v2".into(),
            title: None,
            url: None,
            locator: None,
            quote: quote.map(str::to_string),
        }];
        DiffOp::AddUnit { id, kind, content }
    };
    assert!(refused(&mut lab, "alice", vec![extracted(None)]).contains("verbatim"));
    ok(&mut lab, "alice", vec![
        extracted(Some("we measured ten kelvin")),
        unit(UnitKind::Explanation, "theory"),
        edge("lit", EdgeKind::Supports, "theory"),
    ]);
    assert_eq!(get(&lab, "theory").status, UnitStatus::Conjecture);
    ok(&mut lab, "bob", vec![unit(UnitKind::Review, "r"), edge("r", EdgeKind::Reviews, "lit")]);
    assert_eq!(get(&lab, "theory").status, UnitStatus::Surviving);
    assert_eq!(lab.contributor("alice").unwrap().unwrap().record.extracted_units, 1);
    for id in ["2307.12008", "https://arxiv.org/abs/2307.12008v1", "arXiv:2307.12008"] {
        assert_eq!(lab.lookup_source(id, 1).unwrap().findings.len(), 1, "{id}");
    }
}

// ── Arguments and credit ────────────────────────────────────────────────

#[test]
fn an_argument_reports_what_changed_under_it() {
    let mut lab = lab();
    surviving(&mut lab);
    let mut c = UnitContent::new("Why the theory holds", "Abstract with 5% & _underscores_.");
    c.sections = vec![
        Section { heading: "Evidence".into(), text: "We measured it.".into(), cites: vec!["support".into()] },
        Section { heading: "Claim".into(), text: "So it holds.".into(), cites: vec!["theory".into(), "support".into()] },
    ];
    c.credits = vec![Credit {
        name: "Alice Example".into(),
        key_id: None,
        orcid: None,
        affiliation: None,
        roles: [CreditRole::Investigation].into(),
    }];
    ok(&mut lab, "alice", vec![DiffOp::add_unit("arg", UnitKind::Argument, c)]);
    let view = lab.argument("arg").unwrap().unwrap();
    assert_eq!(view.concerns, Vec::<String>::new());
    assert!(view.to_markdown().contains("So it holds. [2][1]"));
    assert!(view.to_latex().contains("5\\% \\& \\_underscores\\_"));
    assert_eq!(lab.get_unit_detail("support").unwrap().unwrap().cited_by.len(), 1);

    let patch = UnitPatch { body: Some("changed".into()), ..Default::default() };
    ok(&mut lab, "alice", vec![DiffOp::UpdateUnit { id: "support".into(), patch: Box::new(patch) }]);
    ok(&mut lab, "bob", vec![unit(UnitKind::Criticism, "flaw"), edge("flaw", EdgeKind::Challenges, "theory")]);
    let concerns = lab.argument("arg").unwrap().unwrap().concerns.join("\n");
    assert!(concerns.contains("changed after") && concerns.contains("doesn't mention: \"flaw\""), "{concerns}");

    // Republishing the argument means its author has seen the changes.
    let patch = UnitPatch { title: Some("Why the theory still holds".into()), ..Default::default() };
    ok(&mut lab, "alice", vec![DiffOp::UpdateUnit { id: "arg".into(), patch: Box::new(patch) }]);
    assert!(!lab.argument("arg").unwrap().unwrap().concerns.join("\n").contains("changed after"));
    verified(&lab);
}

#[test]
fn contribution_records_count_the_unglamorous_work() {
    let mut lab = lab();
    surviving(&mut lab);
    ok(&mut lab, "bob", vec![
        unit(UnitKind::Review, "r"),
        edge("r", EdgeKind::Reviews, "theory"),
        measured("rep", 10.5, 1.0),
        edge("rep", EdgeKind::Replicates, "support"),
        unit(UnitKind::Criticism, "crit"),
        edge("crit", EdgeKind::Challenges, "theory"),
    ]);
    let patch = UnitPatch { scope: Some(Some("only below 20 K".into())), ..Default::default() };
    ok(&mut lab, "alice", vec![DiffOp::UpdateUnit { id: "theory".into(), patch: Box::new(patch) }]);
    let bob = lab.contributor("bob").unwrap().unwrap().record;
    assert_eq!((bob.reviews_given, bob.replications_done, bob.criticisms_made, bob.criticisms_that_led_to_change), (1, 1, 1, 1));
    let alice = lab.contributor("alice").unwrap().unwrap().record;
    assert_eq!((alice.reproduced_by_others, alice.built_on_by), (1, 1));

    let commit = lab.list_commits(1).unwrap().remove(0);
    let receipt = lab.receipt(&commit.id).unwrap();
    assert!(verify_digest_signature(&receipt_digest(&receipt.commit_id, &receipt.received_at), &receipt.signature).unwrap());
}

// ── General properties ──────────────────────────────────────────────────

/// Small deterministic generator, so a failure can be replayed.
struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

#[test]
fn incremental_status_always_equals_a_full_replay() {
    for seed in 1..=4u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut lab = lab();
        let people = ["ann", "ben", "cy", "di"];
        let mut units: Vec<(String, UnitKind)> = Vec::new();
        let mut applied = 0;
        for step in 0..70 {
            let who = people[rng.below(people.len())];
            let mut ops = Vec::new();
            if units.len() < 4 || rng.below(3) > 0 {
                let kinds = [UnitKind::Finding, UnitKind::Finding, UnitKind::Explanation, UnitKind::Criticism, UnitKind::Review, UnitKind::Problem];
                let kind = kinds[rng.below(kinds.len())];
                let slug = format!("u{step}");
                ops.push(if kind == UnitKind::Finding { measured(&slug, rng.below(4) as f64 * 5.0, 1.0) } else { unit(kind, &slug) });
                for _ in 0..rng.below(3) {
                    if let Some((target, _)) = units.get(rng.below(units.len().max(1))) {
                        let link = match kind {
                            UnitKind::Finding => [EdgeKind::Supports, EdgeKind::Challenges, EdgeKind::Replicates][rng.below(3)],
                            UnitKind::Explanation => [EdgeKind::Supersedes, EdgeKind::Resolves][rng.below(2)],
                            UnitKind::Criticism => EdgeKind::Challenges,
                            UnitKind::Review => EdgeKind::Reviews,
                            _ => EdgeKind::DependsOn,
                        };
                        ops.push(edge(&slug, link, target));
                    }
                }
                let out = lab.commit_diff(&proposal(who, ops)).unwrap();
                if out.ok {
                    units.push((slug, kind));
                    applied += 1;
                }
                continue;
            }
            let (target, _) = units[rng.below(units.len())].clone();
            let (other, _) = units[rng.below(units.len())].clone();
            let owner = get(&lab, &target).author;
            let op = match rng.below(4) {
                0 => DiffOp::Retract { id: target, reason: "wrong".into() },
                1 => DiffOp::UpdateUnit { id: target, patch: Box::new(UnitPatch { body: Some(format!("edit {step}")), ..Default::default() }) },
                2 => edge(&other, EdgeKind::Resolves, &target),
                _ => DiffOp::SetProfile { profile: Profile { affiliation: Some(["X", "Y"][rng.below(2)].into()), ..Default::default() } },
            };
            applied += usize::from(lab.commit_diff(&proposal(&owner, vec![op])).unwrap().ok);
        }
        assert!(applied > 30, "seed {seed} only applied {applied}");
        let statuses: BTreeSet<&str> = lab.snapshot().unwrap().units.iter().map(|u| u.status.as_str()).collect();
        assert!(statuses.len() >= 4, "seed {seed} is too tame: {statuses:?}");
        // verify_integrity replays from nothing and compares every row.
        let report = lab.verify_integrity().unwrap();
        assert!(report.ok, "seed {seed}: {:?}", report.errors);
    }
}

#[test]
fn queries_search_filter_and_admit_truncation() {
    let mut lab = lab();
    let mut ops: Vec<DiffOp> = (0..30).map(|i| unit(UnitKind::Finding, &format!("f{i}"))).collect();
    let mut c = UnitContent::new("Magic-angle graphene", "superconducts \"below\" 1.7 K");
    c.tags = ["2d".to_string()].into();
    ops.push(DiffOp::add_unit("tbg", UnitKind::Finding, c));
    ok(&mut lab, "alice", ops);
    let q = |f: QueryFilter| lab.query(&f).unwrap();
    let r = q(QueryFilter { limit: Some(5), ..Default::default() });
    assert_eq!((r.units.len(), r.total), (5, 31));
    let search = |s: &str| q(QueryFilter { search: Some(s.into()), ..Default::default() });
    assert_eq!(search("superconduct").units[0].title, "Magic-angle graphene");
    assert_eq!(search("graphene unrelatedword").total, 1);
    for odd in ["\"", "AND OR NOT", "a* b:c (", "NEAR(x)"] {
        search(odd);
    }
    assert_eq!(q(QueryFilter { tag: Some("2d".into()), ..Default::default() }).total, 1);
    assert_eq!(q(QueryFilter { kind: Some(UnitKind::Problem), ..Default::default() }).total, 0);
}

#[test]
fn blobs_travel_with_the_commits_that_need_them() {
    let mut a = lab();
    let hash = a.put_blob(b"raw data").unwrap();
    let mut c = UnitContent::new("data", "body");
    c.artifacts = vec![ArtifactRef { label: "raw".into(), kind: "data".into(), uri: format!("blake3:{hash}"), blake3: Some(hash.clone()) }];
    ok(&mut a, "alice", vec![DiffOp::add_unit("d", UnitKind::Artifact, c)]);
    let mut b = lab();
    b.import_bundle(&a.export_bundle(None, 10).unwrap()).unwrap();
    assert_eq!(b.get_blob(&hash).unwrap().unwrap(), b"raw data");
    fs::write(hash_dir(&b.dir.join("blobs"), &hash), b"altered").unwrap();
    assert!(b.get_blob(&hash).is_err());
    assert!(b.get_blob("../../config.json").is_err());
    assert!(!b.verify_integrity().unwrap().ok);
}

#[test]
fn local_policies_gate_new_work_but_not_history() {
    let mut a = lab();
    surviving(&mut a);
    let mut b = lab();
    b.update_config(|c| {
        c.policies = vec![DomainPolicy { domain: "general".into(), require_measurements_for_findings: true, ..Default::default() }]
    })
    .unwrap();
    assert!(refused(&mut b, "bob", vec![unit(UnitKind::Finding, "vague")]).contains("requires measurements"));
    b.import_bundle(&a.export_bundle(None, 10).unwrap()).unwrap();
    assert_eq!(a.snapshot().unwrap(), b.snapshot().unwrap());
}

#[test]
#[cfg(unix)]
fn private_keys_are_private_and_names_do_not_collide() {
    use std::os::unix::fs::PermissionsExt;
    let lab = lab();
    let dotted = lab.ensure_identity("a.b", AuthorKind::Human).unwrap();
    let scored = lab.ensure_identity("a_b", AuthorKind::Human).unwrap();
    assert_ne!(dotted.keypair.key_id, scored.keypair.key_id);
    let mode = fs::metadata(lab.key_path("a.b")).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    assert_eq!(lab.local_identities().unwrap().len(), 2);
}

/// Run with `cargo test --release -p scios-store -- --ignored --nocapture`.
#[test]
#[ignore = "timing, not correctness"]
fn scale() {
    use std::time::Instant;
    let mut lab = lab();
    for batch in 0..20 {
        let mut ops = Vec::new();
        for i in 0..500 {
            let slug = format!("f{batch}_{i}");
            ops.push(measured(&slug, i as f64, 1.0));
            let theory = format!("t{batch}_{i}");
            ops.push(unit(UnitKind::Explanation, &theory));
            ops.push(edge(&slug, EdgeKind::Supports, &theory));
        }
        ok(&mut lab, "alice", ops);
    }
    let time = |name: &str, f: &mut dyn FnMut()| {
        let t = Instant::now();
        f();
        println!("{name}: {:.1} ms", t.elapsed().as_secs_f64() * 1e3);
    };
    println!("{} units", lab.status().unwrap().units);
    let mut i = 0;
    time("commit one unit and link", &mut || {
        i += 1;
        ok(&mut lab, "bob", vec![unit(UnitKind::Criticism, &format!("c{i}")), edge(&format!("c{i}"), EdgeKind::Challenges, "t3_3")]);
    });
    time("frontier", &mut || drop(lab.frontier(12).unwrap()));
    time("search", &mut || drop(lab.query(&QueryFilter { search: Some("body theory".into()), ..Default::default() }).unwrap()));
    time("review queue", &mut || drop(lab.review_queue(None, 20).unwrap()));
    time("problems", &mut || drop(lab.problem_situations().unwrap()));
    time("verify with full replay", &mut || verified(&lab));
    time("rebuild", &mut || assert!(lab.rebuild().unwrap() > 0));
}

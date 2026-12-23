//! Zero-I/O core of science-os: the data model, signing, the rules for applying a
//! commit, and the computation of status from evidence.

pub mod argument;
pub mod crypto;
pub mod derive;
pub mod dossier;
pub mod model;
pub mod problems;
pub mod quantity;
pub mod question;
pub mod rules;
pub mod text;
pub mod understand;

pub use argument::{render_argument, ArgumentView, CitedUnit};
pub use crypto::*;
pub use derive::{replication_outcome, trusted_keys, Derived, Graph, INFLUENCE_RADIUS};
pub use dossier::{
    build_domain_dossier, build_frontier, build_topic_brief, DomainDossier, DossierCrossLink,
    DossierDebate, DossierExplanation, DossierFinding, DossierUnitRef, FrontierCounts,
    FrontierProblem, FrontierSnapshot, TagCount, TopicBrief,
};
pub use model::*;
pub use problems::{compute_explanatory_stats, detect_conflicts, detect_problem_situations, MeasurementConflict};
pub use quantity::{in_unit, normalize_name, parse_unit, scale_of, Agreement, Comparison, ParsedUnit};
pub use question::{
    build_question, quantity_names, show_number, Answer, Linked, Objection, QuestionParts, QuestionView, Standing, ReportedValue, ReportedValues,
};
pub use understand::{understand, Range, Understood};
pub use rules::{
    apply, bound_id, epistemic_rules, format_time, is_safe_relative_path, lint, matches_proposal, parse_payload,
    parse_proposal, prepare, references, slug_of, Candidates, Changes,
};

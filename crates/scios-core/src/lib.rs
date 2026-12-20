pub mod crypto;
pub mod dossier;
pub mod model;
pub mod problems;
pub mod rules;

pub use crypto::{
    compute_key_id, decode_hex, encode_hex, generate_api_token, generate_keypair, hash_api_token,
    sign_digest, verify_digest_signature, PqKeypair, PqSignature, PQ_ALGORITHM,
};
pub use dossier::{
    build_domain_dossier, build_frontier, build_topic_brief, DomainDossier, DossierCrossLink,
    DossierDebate, DossierExplanation, DossierFinding, DossierUnitRef, FrontierCounts,
    FrontierProblem, FrontierSnapshot, TagCount, TopicBrief,
};
pub use model::*;
pub use problems::{compute_explanatory_stats, detect_problem_situations};
pub use rules::{epistemic_rules, validate_proposal, validate_proposal_with_policies};

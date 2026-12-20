mod seed_fixture;

use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};

use scios_core::{AuthorKind, DiffProposal, SyncBundle, UnitKind, UnitStatus};
use scios_proto::{serve_http, serve_mcp_stdio, serve_unix_daemon, HttpServerConfig};
use scios_store::{QueryFilter, ScienceStore};

#[derive(Parser)]
#[command(
    name = "scios",
    version,
    about = "science-os: headless post-quantum BLAKE3 + ML-DSA-65 epistemic kernel"
)]
struct Cli {
    /// Path to science-os repository root
    #[arg(long, default_value = ".", global = true)]
    repo: PathBuf,

    /// Emit machine-readable JSON output
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Clone, Copy, ValueEnum)]
enum CliUnitKind {
    Problem,
    Procedure,
    Finding,
    Explanation,
    Criticism,
    Artifact,
}

impl From<CliUnitKind> for UnitKind {
    fn from(value: CliUnitKind) -> Self {
        match value {
            CliUnitKind::Problem => UnitKind::Problem,
            CliUnitKind::Procedure => UnitKind::Procedure,
            CliUnitKind::Finding => UnitKind::Finding,
            CliUnitKind::Explanation => UnitKind::Explanation,
            CliUnitKind::Criticism => UnitKind::Criticism,
            CliUnitKind::Artifact => UnitKind::Artifact,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum CliUnitStatus {
    Active,
    Resolved,
    Conjecture,
    Surviving,
    Contested,
    Superseded,
    Refuted,
    Archived,
}

impl From<CliUnitStatus> for UnitStatus {
    fn from(value: CliUnitStatus) -> Self {
        match value {
            CliUnitStatus::Active => UnitStatus::Active,
            CliUnitStatus::Resolved => UnitStatus::Resolved,
            CliUnitStatus::Conjecture => UnitStatus::Conjecture,
            CliUnitStatus::Surviving => UnitStatus::Surviving,
            CliUnitStatus::Contested => UnitStatus::Contested,
            CliUnitStatus::Superseded => UnitStatus::Superseded,
            CliUnitStatus::Refuted => UnitStatus::Refuted,
            CliUnitStatus::Archived => UnitStatus::Archived,
        }
    }
}

#[derive(Subcommand)]
enum Commands {
    /// Initialize a new .scios Merkle DAG repository with an ML-DSA-65 keypair
    Init {
        #[arg(long)]
        seed: bool,
    },
    /// Generate a named post-quantum ML-DSA-65 signing keypair
    Keygen {
        #[arg(default_value = "default")]
        name: String,
    },
    /// Show repository HEAD, PQ key ID, and counts
    Status,
    /// Query units and edges using indexed SQL and SQLite FTS5
    Query {
        #[arg(long, value_enum)]
        kind: Option<CliUnitKind>,
        #[arg(long, value_enum)]
        status: Option<CliUnitStatus>,
        #[arg(long)]
        domain: Option<String>,
        #[arg(long)]
        search: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long)]
        offset: Option<usize>,
    },
    /// Inspect a unit, its typed edges, and downstream dependency impact
    Inspect { id: String },
    /// Print structural domain dossier (explanations, findings, debates, open problems)
    Dossier {
        #[arg(default_value = "all")]
        domain: String,
    },
    /// Compile a category-free dynamic brief around a query or focal unit ID
    Brief {
        #[arg(long)]
        query: Option<String>,
        #[arg(long)]
        unit: Option<String>,
        #[arg(long, default_value_t = 1)]
        hops: usize,
    },
    /// Look up all units citing an external paper/source (arXiv ID, DOI, URL)
    Source {
        id: String,
        #[arg(long, default_value_t = 1)]
        hops: usize,
    },
    /// Manage registered contributors with ML-DSA-65 keys and personal API tokens
    Contributor {
        #[command(subcommand)]
        action: ContributorAction,
    },
    /// Show the live knowledge frontier (debates, unexplained findings, recent commits)
    Frontier {
        #[arg(long, default_value_t = 12)]
        limit: usize,
    },
    /// Detect active epistemic problem situations
    Problems,
    /// Print objective non-gameable graph statistics for all explanations
    Stats,
    /// List deterministic epistemic validation rules
    Rules,
    /// Show recent BLAKE3 + ML-DSA-65 signed commits
    Log {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Verify BLAKE3 Merkle DAG hashes and ML-DSA-65 post-quantum signatures on disk
    Verify,
    /// Dry-run a DiffProposal JSON file (or '-' for stdin) against epistemic rules
    Validate { input: String },
    /// Atomically commit and ML-DSA-65 sign a DiffProposal JSON file (or '-' for stdin)
    Commit { input: String },
    /// Export a signed SyncBundle JSON for federated replication
    Export {
        #[arg(long)]
        since: Option<String>,
    },
    /// Verify and import a signed SyncBundle JSON file (or '-' for stdin)
    Import { input: String },
    /// Start stdio Model Context Protocol (MCP) server for AI agents
    Mcp,
    /// Start local Unix domain socket JSON-RPC 2.0 daemon
    Daemon {
        #[arg(long)]
        socket: Option<PathBuf>,
    },
    /// Start hosted multi-user HTTP + Remote MCP + Sync + SSE server
    Serve {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 8080)]
        port: u16,
        #[arg(long)]
        api_key: Option<String>,
        #[arg(long, default_value = "*")]
        cors_origin: String,
        #[arg(long, default_value_t = 30)]
        max_writes_per_minute: usize,
    },
}

#[derive(Subcommand)]
enum ContributorAction {
    /// Register a contributor handle and issue a dedicated ML-DSA-65 keypair + bearer token
    Register {
        #[arg(long)]
        handle: String,
        #[arg(long, default_value = "human")]
        kind: String,
        #[arg(long)]
        affiliation: Option<String>,
        #[arg(long)]
        orcid: Option<String>,
    },
    /// List registered contributors (public metadata only)
    List,
}

fn read_input(input: &str) -> Result<String, Box<dyn std::error::Error>> {
    if input == "-" {
        let mut buf = String::new();
        io::stdin().read_to_string(&mut buf)?;
        Ok(buf)
    } else {
        Ok(fs::read_to_string(input)?)
    }
}

fn print_json<T: serde::Serialize>(val: &T) -> Result<(), Box<dyn std::error::Error>> {
    println!("{}", serde_json::to_string_pretty(val)?);
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Init { seed } => {
            let mut store = ScienceStore::init(&cli.repo)?;
            let mut seeded_commits = Vec::new();
            if seed {
                for prop in seed_fixture::demo_seed_proposals() {
                    let out = store.commit_diff(&prop)?;
                    if !out.ok {
                        return Err(format!(
                            "seed failed validation: {:?}",
                            out.validation.errors
                        )
                        .into());
                    }
                    if let Some(c) = out.commit {
                        seeded_commits.push(c);
                    }
                }
            }
            let status = store.status()?;
            if cli.json {
                print_json(&serde_json::json!({
                    "initialized": true,
                    "seeded_commits": seeded_commits.len(),
                    "status": status,
                }))?;
            } else {
                println!(
                    "Initialized science-os repository at {} (ML-DSA-65 key={})",
                    store.scios_dir().display(),
                    status.key_id.as_deref().unwrap_or("none")
                );
                if seed {
                    println!(
                        "Seeded {} commits ({} units, {} edges). HEAD: {}",
                        seeded_commits.len(),
                        status.units,
                        status.edges,
                        status.head.as_deref().unwrap_or("<empty>")
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Commands::Keygen { name } => {
            let store = ScienceStore::open(&cli.repo)?;
            let kp = store.generate_and_save_key(&name)?;
            if cli.json {
                print_json(&serde_json::json!({
                    "algorithm": kp.algorithm,
                    "key_id": kp.key_id,
                    "public_key_hex": kp.public_key_hex,
                }))?;
            } else {
                println!(
                    "Generated {} keypair '{}' (key_id={})",
                    kp.algorithm, name, kp.key_id
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        Commands::Status => {
            let store = ScienceStore::open(&cli.repo)?;
            let status = store.status()?;
            if cli.json {
                print_json(&status)?;
            } else {
                println!("Repository: {}", status.root);
                println!("HEAD:       {}", status.head.as_deref().unwrap_or("<empty>"));
                println!(
                    "PQ Key ID:  {}",
                    status.key_id.as_deref().unwrap_or("<none>")
                );
                println!("Units:      {}", status.units);
                println!("Edges:      {}", status.edges);
                println!("Commits:    {}", status.commits);
            }
            Ok(ExitCode::SUCCESS)
        }
        Commands::Query {
            kind,
            status,
            domain,
            search,
            limit,
            offset,
        } => {
            let store = ScienceStore::open(&cli.repo)?;
            let snap = store.query(&QueryFilter {
                kind: kind.map(Into::into),
                status: status.map(Into::into),
                domain,
                search,
                limit,
                offset,
            })?;
            if cli.json {
                print_json(&snap)?;
            } else {
                println!("{} unit(s), {} edge(s):", snap.units.len(), snap.edges.len());
                for u in &snap.units {
                    println!(
                        "  [{} | {} | {}] {} — {}",
                        u.id,
                        u.kind.as_str(),
                        u.status.as_str(),
                        u.domain,
                        u.title
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Commands::Inspect { id } => {
            let store = ScienceStore::open(&cli.repo)?;
            let Some(detail) = store.get_unit_detail(&id)? else {
                eprintln!("Unit \"{id}\" not found.");
                return Ok(ExitCode::from(1));
            };
            if cli.json {
                print_json(&detail)?;
            } else {
                let u = &detail.unit;
                println!(
                    "{} [{} | {} | {}]",
                    u.title,
                    u.id,
                    u.kind.as_str(),
                    u.status.as_str()
                );
                println!("BLAKE3: {}", u.content_hash);
                println!(
                    "Domain: {} | Author: {} ({}) | v{}",
                    u.domain,
                    u.author,
                    u.author_kind.as_str(),
                    u.version
                );
                println!("Body:   {}", u.body);
                if let Some(scope) = &u.scope {
                    println!("Scope:  {scope}");
                }
                if !u.measurements.is_empty() {
                    println!("Measurements: {:?}", u.measurements);
                }
                println!("Incoming ({}):", detail.incoming.len());
                for item in &detail.incoming {
                    println!(
                        "  <- [{}] {} ({})",
                        item.edge.kind.as_str(),
                        item.unit.id,
                        item.edge.rationale
                    );
                }
                println!("Outgoing ({}):", detail.outgoing.len());
                for item in &detail.outgoing {
                    println!(
                        "  -> [{}] {} ({})",
                        item.edge.kind.as_str(),
                        item.unit.id,
                        item.edge.rationale
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Commands::Dossier { domain } => {
            let store = ScienceStore::open(&cli.repo)?;
            let dossier = store.dossier(&domain)?;
            if cli.json {
                print_json(&dossier)?;
            } else {
                println!(
                    "Domain Dossier: {} ({} units)",
                    dossier.domain, dossier.total_units
                );
                println!(
                    "  Surviving explanations: {}",
                    dossier.surviving_explanations.len()
                );
                println!(
                    "  Active conjectures:     {}",
                    dossier.active_conjectures.len()
                );
                println!("  Empirical findings:     {}", dossier.findings.len());
                println!("  Active debates:         {}", dossier.debates.len());
                println!("  Open problems:          {}", dossier.open_problems.len());
                println!(
                    "  Cross-domain links:     {}",
                    dossier.cross_domain_links.len()
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        Commands::Brief { query, unit, hops } => {
            let store = ScienceStore::open(&cli.repo)?;
            let brief = store.brief(query.as_deref(), unit.as_deref(), hops)?;
            if cli.json {
                print_json(&brief)?;
            } else {
                println!(
                    "Topic Brief: {} ({} unit(s) in {}-hop neighborhood)",
                    brief.label, brief.total_units, hops
                );
                println!(
                    "  Surviving explanations: {}",
                    brief.surviving_explanations.len()
                );
                println!(
                    "  Active conjectures:     {}",
                    brief.active_conjectures.len()
                );
                println!("  Empirical findings:     {}", brief.findings.len());
                println!("  Active debates:         {}", brief.debates.len());
                println!("  Open problems:          {}", brief.open_problems.len());
                println!(
                    "  Adjacent bridges:       {}",
                    brief.adjacent_bridges.len()
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        Commands::Source { id, hops } => {
            let store = ScienceStore::open(&cli.repo)?;
            let brief = store.lookup_source(&id, hops)?;
            if cli.json {
                print_json(&brief)?;
            } else {
                println!(
                    "Source Brief: {} ({} unit(s) in {}-hop neighborhood)",
                    brief.label, brief.total_units, hops
                );
                println!("  Surviving explanations: {}", brief.surviving_explanations.len());
                println!("  Active conjectures:     {}", brief.active_conjectures.len());
                println!("  Empirical findings:     {}", brief.findings.len());
                println!("  Active debates:         {}", brief.debates.len());
                println!("  Open problems:          {}", brief.open_problems.len());
            }
            Ok(ExitCode::SUCCESS)
        }
        Commands::Contributor { action } => {
            let store = ScienceStore::open(&cli.repo)?;
            match action {
                ContributorAction::Register {
                    handle,
                    kind,
                    affiliation,
                    orcid,
                } => {
                    let author_kind = match kind.to_ascii_lowercase().as_str() {
                        "agent" => AuthorKind::Agent,
                        "system" => AuthorKind::System,
                        _ => AuthorKind::Human,
                    };
                    let reg = store.register_contributor(
                        &handle,
                        author_kind,
                        affiliation.as_deref(),
                        orcid.as_deref(),
                    )?;
                    if cli.json {
                        print_json(&reg)?;
                    } else {
                        println!(
                            "Registered @{} ({}, ML-DSA-65 key_id={})",
                            reg.contributor.handle,
                            reg.contributor.author_kind.as_str(),
                            reg.contributor.key_id
                        );
                        println!("Bearer token (save securely): {}", reg.api_token);
                    }
                }
                ContributorAction::List => {
                    let list = store.list_contributors()?;
                    if cli.json {
                        print_json(&list)?;
                    } else {
                        for c in &list {
                            println!(
                                "  @{} ({}) · key_id={}",
                                c.handle,
                                c.author_kind.as_str(),
                                c.key_id
                            );
                        }
                    }
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Commands::Frontier { limit } => {
            let store = ScienceStore::open(&cli.repo)?;
            let frontier = store.frontier(limit)?;
            if cli.json {
                print_json(&frontier)?;
            } else {
                println!(
                    "Knowledge Frontier ({} units · {} edges · {} commits):",
                    frontier.counts.total_units,
                    frontier.counts.total_edges,
                    frontier.counts.total_commits
                );
                println!("  Active debates: {}", frontier.debates.len());
                for d in &frontier.debates {
                    println!(
                        "    - [{} challenge(s)] {}",
                        d.challenges.len(),
                        d.target_title
                    );
                }
                println!("  Open problems & anomalies: {}", frontier.open_problems.len());
                for p in &frontier.open_problems {
                    println!("    - [{}] {}", p.reason, p.title);
                }
                println!("  Recent commits: {}", frontier.recent_commits.len());
            }
            Ok(ExitCode::SUCCESS)
        }
        Commands::Problems => {
            let store = ScienceStore::open(&cli.repo)?;
            let problems = store.problem_situations()?;
            if cli.json {
                print_json(&problems)?;
            } else {
                println!("{} problem situation(s) detected:", problems.len());
                for p in &problems {
                    println!(
                        "  [{:?} | {:?}] {} — {}",
                        p.severity, p.kind, p.title, p.description
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Commands::Stats => {
            let store = ScienceStore::open(&cli.repo)?;
            let stats = store.explanatory_stats()?;
            if cli.json {
                print_json(&stats)?;
            } else {
                for s in &stats {
                    println!(
                        "  [{} | {} | falsifiers={}] {} (domains={}, findings={}, unresolved_challenges={})",
                        s.explanation_id,
                        s.status.as_str(),
                        s.has_falsifiers,
                        s.title,
                        s.domains_connected.len(),
                        s.supporting_findings,
                        s.unresolved_challenges
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Commands::Rules => {
            let store = ScienceStore::open(&cli.repo)?;
            let rules = store.list_rules();
            if cli.json {
                print_json(&rules)?;
            } else {
                for r in &rules {
                    println!("[{:?}] {} — {}: {}", r.severity, r.id, r.name, r.description);
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Commands::Log { limit } => {
            let store = ScienceStore::open(&cli.repo)?;
            let commits = store.list_commits(limit)?;
            if cli.json {
                print_json(&commits)?;
            } else {
                for c in &commits {
                    let sig_tag = c
                        .signature
                        .as_ref()
                        .map(|s| format!("pq:{}", &s.key_id[..8]))
                        .unwrap_or_else(|| "unsigned".to_string());
                    println!(
                        "{} | {} | {} | {} op(s) | {}",
                        &c.id[..12],
                        sig_tag,
                        c.author,
                        c.operations.len(),
                        c.message
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Commands::Verify => {
            let store = ScienceStore::open(&cli.repo)?;
            let report = store.verify_integrity()?;
            if cli.json {
                print_json(&report)?;
            } else if report.ok {
                println!(
                    "OK: Verified {} commit(s), {} ML-DSA-65 signature(s), and {} BLAKE3 object(s). HEAD={}",
                    report.commits_verified,
                    report.signatures_verified,
                    report.objects_verified,
                    report.head.as_deref().unwrap_or("<empty>")
                );
            } else {
                println!("FAILED integrity check:");
                for err in &report.errors {
                    println!("  - {err}");
                }
            }
            Ok(if report.ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(2)
            })
        }
        Commands::Validate { input } => {
            let store = ScienceStore::open(&cli.repo)?;
            let raw = read_input(&input)?;
            let proposal: DiffProposal = serde_json::from_str(&raw)?;
            let result = store.validate_diff(&proposal)?;
            if cli.json {
                print_json(&result)?;
            } else {
                println!("Valid: {}", result.valid);
                for e in &result.errors {
                    println!("  ERROR [{}]: {}", e.rule_id, e.message);
                }
                for w in &result.warnings {
                    println!("  WARN  [{}]: {}", w.rule_id, w.message);
                }
            }
            Ok(if result.valid {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
        Commands::Commit { input } => {
            let mut store = ScienceStore::open(&cli.repo)?;
            let raw = read_input(&input)?;
            let proposal: DiffProposal = serde_json::from_str(&raw)?;
            let outcome = store.commit_diff(&proposal)?;
            if cli.json {
                print_json(&outcome)?;
            } else if let Some(commit) = &outcome.commit {
                println!(
                    "Committed {} ({} op(s), signed={})",
                    commit.id,
                    commit.operations.len(),
                    commit.signature.is_some()
                );
            } else {
                println!("Commit blocked by epistemic rule engine:");
                for e in &outcome.validation.errors {
                    println!("  ERROR [{}]: {}", e.rule_id, e.message);
                }
            }
            Ok(if outcome.ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
        Commands::Export { since } => {
            let store = ScienceStore::open(&cli.repo)?;
            let bundle = store.export_bundle(since.as_deref())?;
            print_json(&bundle)?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Import { input } => {
            let mut store = ScienceStore::open(&cli.repo)?;
            let raw = read_input(&input)?;
            let bundle: SyncBundle = serde_json::from_str(&raw)?;
            let report = store.import_bundle(&bundle)?;
            print_json(&report)?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Mcp => {
            let mut store = ScienceStore::open_or_init(&cli.repo)?;
            serve_mcp_stdio(&mut store)?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Daemon { socket } => {
            let mut store = ScienceStore::open_or_init(&cli.repo)?;
            let sock_path = socket.unwrap_or_else(|| store.scios_dir().join("scios.sock"));
            serve_unix_daemon(&mut store, &sock_path)?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Serve {
            host,
            port,
            api_key,
            cors_origin,
            max_writes_per_minute,
        } => {
            let store = ScienceStore::open_or_init(&cli.repo)?;
            serve_http(
                store,
                HttpServerConfig {
                    host,
                    port,
                    api_key,
                    cors_origin,
                    max_writes_per_minute,
                },
            )?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

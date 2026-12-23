mod run;
mod target;

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, IsTerminal, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use serde_json::{json, Value};

use scios_core::argument::format_measurement;
use scios_core::*;
use scios_proto::{serve_http, serve_mcp_stdio, HttpServerConfig};
use scios_store::{CommitOutcome, LocalIdentity, Member, QueryFilter, ScienceStore};
use target::{producing_run, Remote, Target};

pub type Res<T> = Result<T, Box<dyn std::error::Error>>;

#[derive(Parser)]
#[command(name = "scios", version, about = "science-os: publish, check and build on scientific claims")]
struct Cli {
    /// Repository folder
    #[arg(long, default_value = ".", global = true, env = "SCIOS_REPO")]
    repo: PathBuf,
    /// Print JSON
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(clap::Args)]
struct Author {
    /// Sign as this identity. Optional if this machine has exactly one
    #[arg(long = "as", env = "SCIOS_AUTHOR", value_name = "HANDLE")]
    handle: Option<String>,
}

#[derive(clap::Args)]
struct Node {
    /// Publish to a shared node instead of the local repository
    #[arg(long, value_name = "URL", env = "SCIOS_NODE")]
    to: Option<String>,
}

macro_rules! parser {
    ($name:ident, $t:ty) => {
        fn $name(text: &str) -> Result<$t, String> {
            <$t>::parse(text).ok_or_else(|| {
                format!("use one of: {}", <$t>::ALL.iter().map(|v| v.as_str()).collect::<Vec<_>>().join(", "))
            })
        }
    };
}
parser!(kind, UnitKind);
parser!(status, UnitStatus);
parser!(evidence, EvidenceLevel);
parser!(author_kind, AuthorKind);
parser!(verdict, ReviewVerdict);
parser!(aspect, ReviewAspect);
parser!(severity, CriticismSeverity);

#[derive(Subcommand)]
enum Cmd {
    /// Create a repository in the --repo folder
    Init,
    /// Manage signing keys on this machine
    Id {
        #[command(subcommand)]
        action: IdCmd,
    },
    /// Counts, heads and trust settings
    Status,

    /// Run a command and publish what it measured
    #[command(after_help = "The command runs in an empty folder with only the --input files, and must write its\nmeasurements to the results file as JSON:\n  [{\"metric\": \"p_c\", \"value\": 0.5927, \"uncertainty\": 0.0004, \"unit\": \"1\", \"subject\": \"square lattice\"}]\n\nExample:\n  scios run --as ana --title \"Percolation threshold\" --input perc.py -- python3 perc.py")]
    Run {
        #[command(flatten)]
        author: Author,
        #[command(flatten)]
        node: Node,
        /// What the finding claims
        #[arg(long)]
        title: String,
        #[arg(long, default_value = "")]
        body: String,
        /// Short name for the finding
        #[arg(long)]
        id: Option<String>,
        #[arg(long, default_value = "general")]
        domain: String,
        /// File the command needs. Repeat for more
        #[arg(long = "input", value_name = "FILE")]
        inputs: Vec<String>,
        /// Variable the command needs, NAME or NAME=VALUE. It is published
        #[arg(long = "env", value_name = "NAME")]
        env: Vec<String>,
        /// JSON file the command writes
        #[arg(long, default_value = "results.json")]
        results: String,
        /// Explanation this supports
        #[arg(long)]
        supports: Vec<String>,
        /// Unit this challenges
        #[arg(long)]
        challenges: Vec<String>,
        /// Finding this independently replicates
        #[arg(long)]
        replicates: Vec<String>,
        /// Run and check, but don't publish
        #[arg(long)]
        dry_run: bool,
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Repeat the run behind a finding and publish whether it came out the same
    Rerun {
        finding: String,
        #[command(flatten)]
        author: Author,
        #[command(flatten)]
        node: Node,
        /// Run someone else's code without asking. It gets your permissions
        #[arg(long)]
        allow_exec: bool,
        #[arg(long)]
        dry_run: bool,
    },
    /// Review someone else's unit
    Review {
        unit: String,
        #[command(flatten)]
        author: Author,
        #[command(flatten)]
        node: Node,
        #[arg(long, value_parser = verdict)]
        verdict: ReviewVerdict,
        /// What you checked, comma separated
        #[arg(long, value_delimiter = ',', required = true, value_parser = aspect)]
        checked: Vec<ReviewAspect>,
        /// "none", or describe them
        #[arg(long)]
        competing_interests: String,
        #[arg(long)]
        text: String,
    },
    /// Object to a unit
    Criticize {
        unit: String,
        #[command(flatten)]
        author: Author,
        #[command(flatten)]
        node: Node,
        #[arg(long, default_value = "substantive", value_parser = severity)]
        severity: CriticismSeverity,
        #[arg(long)]
        title: String,
        #[arg(long)]
        text: String,
    },
    /// Withdraw your own unit. It stays visible, with the reason
    Retract {
        unit: String,
        #[command(flatten)]
        author: Author,
        #[command(flatten)]
        node: Node,
        #[arg(long)]
        reason: String,
    },
    /// Publish your name, affiliation and ORCID
    Profile {
        #[command(flatten)]
        author: Author,
        #[command(flatten)]
        node: Node,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        affiliation: Option<String>,
        #[arg(long)]
        orcid: Option<String>,
    },
    /// State that you know who holds a key
    Vouch {
        key_id: String,
        #[command(flatten)]
        author: Author,
        #[command(flatten)]
        node: Node,
        #[arg(long)]
        statement: String,
    },
    /// Check a proposal file (`-` for stdin) without publishing
    Validate { file: String },
    /// Publish a proposal file (`-` for stdin)
    Commit {
        file: String,
        #[command(flatten)]
        node: Node,
    },

    /// Search in your own words, or for a quantity: "critical temperature above 77 K"
    Search {
        text: String,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// Where a question stands: values, rival answers, evidence for and against
    Question { id: String },
    /// Every question, latest activity first
    Questions {
        #[arg(long, default_value_t = 30)]
        limit: usize,
    },
    /// Filter units
    Query {
        search: Option<String>,
        #[arg(long, value_parser = kind)]
        kind: Option<UnitKind>,
        #[arg(long, value_parser = status)]
        status: Option<UnitStatus>,
        #[arg(long, value_parser = evidence)]
        evidence: Option<EvidenceLevel>,
        #[arg(long)]
        domain: Option<String>,
        #[arg(long)]
        tag: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[arg(long, default_value_t = 0)]
        offset: usize,
    },
    /// Show a unit, why it has its status, and what rests on it
    Show { id: String },
    /// Every published version of a unit
    History { id: String },
    /// Render an argument with the current state of its evidence
    Argument {
        id: String,
        /// markdown, latex or zenodo
        #[arg(long, default_value = "markdown")]
        format: String,
    },
    /// BibTeX entry for a unit
    Cite { id: String },
    /// What is known around a search
    Brief {
        query: String,
        #[arg(long, default_value_t = 1)]
        hops: usize,
    },
    /// What happened to a paper's claims, by arXiv ID, DOI or URL
    Source { id: String },
    /// A field at a glance
    Dossier {
        #[arg(default_value = "all")]
        domain: String,
    },
    /// Open debates, unexplained findings and open problems
    Frontier {
        #[arg(long, default_value_t = 12)]
        limit: usize,
    },
    /// Unreviewed work, most relied-on first
    Queue {
        #[command(flatten)]
        author: Author,
        #[arg(long, default_value_t = 15)]
        limit: usize,
    },
    /// Open challenges, conflicts and weakened dependencies
    Problems,
    /// Findings that report different values for the same thing
    Conflicts,
    /// Raw counts per explanation
    Stats,
    /// What a person contributed. Without a name, list everyone
    Contributor { who: Option<String> },
    /// The rules every commit is checked against
    Rules,
    /// Recent commits
    Log {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },

    /// Check every signature and replay the whole log
    Verify,
    /// Recreate the index from the signed commits
    Rebuild,
    /// Signed statement of when this node first held a commit
    Receipt { commit: String },
    /// Choose whose reviews and evidence count on this node
    Trust {
        #[command(subcommand)]
        action: Option<TrustCmd>,
    },
    /// Let a key publish to this node when it is served
    AddMember {
        handle: String,
        key_id: String,
        #[arg(long, default_value = "human", value_parser = author_kind)]
        kind: AuthorKind,
    },

    /// Register your key on a shared node
    Join {
        url: String,
        #[command(flatten)]
        author: Author,
    },
    /// Fetch commits from another node
    Pull { url: String },
    /// Send commits to another node. Needs its operator key
    Push {
        url: String,
        #[arg(long, env = "SCIOS_OPERATOR_KEY", hide_env_values = true)]
        operator_key: String,
    },
    /// Write the log to stdout as JSON, one page per line
    Export {
        #[arg(long)]
        since: Option<String>,
    },
    /// Read exported pages (`-` for stdin)
    Import { file: String },

    /// MCP server on stdio, for agents
    Mcp,
    /// JSON-RPC on a Unix socket
    #[cfg(unix)]
    Daemon {
        #[arg(long)]
        socket: Option<PathBuf>,
    },
    /// HTTP server: web app, JSON-RPC, MCP and sync
    Serve {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 8080)]
        port: u16,
        /// Folder with the built web app
        #[arg(long)]
        web: Option<PathBuf>,
        /// Let anyone register a key and publish
        #[arg(long)]
        open_registration: bool,
        #[arg(long, env = "SCIOS_OPERATOR_KEY", hide_env_values = true)]
        operator_key: Option<String>,
        /// Another web origin that may call this server
        #[arg(long)]
        cors_origin: Option<String>,
        /// Host name of the proxy in front of this server
        #[arg(long)]
        public_host: Option<String>,
        #[arg(long, default_value_t = 60)]
        max_writes_per_minute: usize,
    },
}

#[derive(Subcommand)]
enum IdCmd {
    /// Create a key
    New {
        handle: String,
        #[arg(long, default_value = "human", value_parser = author_kind)]
        kind: AuthorKind,
    },
    List,
    /// Print a key, private half included, to move it to another machine
    Export { handle: String },
    /// Read a key written by `id export` or the web app
    Import { file: String },
}

#[derive(Subcommand)]
enum TrustCmd {
    /// Trust a key directly
    Add { key_id: String },
    Remove { key_id: String },
}

fn read_input(file: &str) -> Res<String> {
    if file == "-" {
        let mut text = String::new();
        io::stdin().read_to_string(&mut text)?;
        return Ok(text);
    }
    fs::read_to_string(file).map_err(|e| format!("{file}: {e}").into())
}

struct Out {
    json: bool,
}

impl Out {
    /// JSON if asked for, otherwise the text.
    fn show(&self, value: &impl serde::Serialize, text: impl FnOnce() -> String) -> Res<ExitCode> {
        let text = if self.json { serde_json::to_string_pretty(value)? } else { text() };
        // `scios query | head` closes the pipe early, which is fine.
        match writeln!(io::stdout(), "{}", text.trim_end()) {
            Err(e) if e.kind() != io::ErrorKind::BrokenPipe => Err(e.into()),
            _ => Ok(ExitCode::SUCCESS),
        }
    }

    fn outcome(&self, outcome: &CommitOutcome) -> Res<ExitCode> {
        self.show(outcome, || {
            let mut text = String::new();
            for e in &outcome.validation.errors {
                text += &format!("error {}: {}\n", e.rule_id, e.message);
            }
            for w in &outcome.validation.warnings {
                text += &format!("note {}: {}\n", w.rule_id, w.message);
            }
            match &outcome.commit {
                Some(c) => {
                    text += &format!("published {} as {}\n", &c.id[..12], c.payload.author);
                    for op in &c.payload.operations {
                        if let DiffOp::AddUnit { id: Some(id), kind, content } = op {
                            text += &format!("  {} {id}  {}\n", kind.as_str(), content.title);
                        }
                    }
                }
                None => text += "nothing was published\n",
            }
            text
        })?;
        Ok(if outcome.ok { ExitCode::SUCCESS } else { ExitCode::from(1) })
    }
}

fn unit_line(u: &Unit) -> String {
    let mut line = format!("{}  [{} · {} · {}]  {}", u.id, u.kind.as_str(), u.status.as_str(), u.evidence.as_str(), u.title);
    if let Some(m) = u.measurements.first() {
        line += &format!("  ({})", format_measurement(m));
    }
    line
}

fn lines<T>(items: &[T], f: impl Fn(&T) -> String) -> String {
    items.iter().map(|i| f(i) + "\n").collect()
}

fn who(store: &ScienceStore, author: &Author) -> Res<LocalIdentity> {
    if let Some(handle) = &author.handle {
        return store
            .local_identity(handle)?
            .ok_or_else(|| format!("no key for \"{handle}\" here. Create one with `scios id new {handle}`").into());
    }
    match store.local_identities()?.as_slice() {
        [one] => Ok(one.clone()),
        [] => Err("create an identity first: `scios id new <your-handle>`".into()),
        _ => Err("this machine has several identities. Choose one with --as".into()),
    }
}

fn target(repo: &PathBuf, node: &Node) -> Res<Target> {
    let store = Box::new(ScienceStore::open(repo)?);
    Ok(match &node.to {
        Some(url) => Target::Remote(store, Remote::new(url)?),
        None => Target::Local(store),
    })
}

fn propose(id: &LocalIdentity, message: String, operations: Vec<DiffOp>) -> DiffProposal {
    DiffProposal { author: id.handle.clone(), author_kind: id.author_kind, message, operations }
}

fn parse_file(file: &str) -> Res<Result<DiffProposal, Vec<RuleViolation>>> {
    let value: Value = serde_json::from_str(&read_input(file)?).map_err(|e| format!("{file} isn't valid JSON: {e}"))?;
    Ok(parse_proposal(value))
}

fn refused(errors: Vec<RuleViolation>) -> CommitOutcome {
    let validation = ValidationResult { valid: false, errors, warnings: Vec::new(), payload: String::new() };
    CommitOutcome { ok: false, commit: None, validation }
}

fn slug(text: &str, prefix: &str) -> String {
    let words: String = text.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' }).collect();
    let name = words.split_whitespace().take(6).collect::<Vec<_>>().join("-");
    let tail = &hash_bytes(format!("{text}{:?}", std::time::SystemTime::now()).as_bytes())[..6];
    format!("{prefix}-{}-{tail}", name.chars().take(48).collect::<String>())
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match execute(cli) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(1)
        }
    }
}

fn execute(cli: Cli) -> Res<ExitCode> {
    let out = Out { json: cli.json };
    let repo = &cli.repo;
    let open = || ScienceStore::open(repo);
    match cli.command {
        Cmd::Init => {
            let store = ScienceStore::init(repo)?;
            out.show(&store.status()?, || {
                format!("created {}\nnext: scios id new <your-handle>", store.scios_dir().display())
            })
        }
        Cmd::Id { action } => identity(&open()?, action, &out),
        Cmd::Status => {
            let s = open()?.status()?;
            out.show(&s, || {
                format!(
                    "{} units, {} links, {} commits by {} key(s)\nheads: {}\n{}",
                    s.units, s.edges, s.commits, s.contributors,
                    if s.heads.is_empty() { "none".to_string() } else { s.heads.join(", ") },
                    if s.trust_configured {
                        "evidence counts only from trusted keys"
                    } else {
                        "no trust roots: every key's evidence counts. See `scios trust`"
                    }
                )
            })
        }

        Cmd::Run { author, node, title, body, id, domain, inputs, env, results, supports, challenges, replicates, dry_run, command } => {
            let mut target = target(repo, &node)?;
            let me = who(target.store(), &author)?;
            let (run_inputs, mut files) = run::collect_inputs(&inputs)?;
            let spec = RunSpec { command, inputs: run_inputs, results_path: results, environment: run::environment(&env)? };
            let output = run::execute(&spec, &files)?;
            if !out.json {
                print!("{}", lines(&output.measurements, |m| format!("measured {}", format_measurement(m))));
            }
            let (artifacts, result_files) = run::artifacts(&output, &spec.results_path);
            files.extend(result_files);

            let finding = id.unwrap_or_else(|| slug(&title, "fnd"));
            // The same code run twice is the same procedure.
            let procedure = format!("run-{}", &hash_bytes(&serde_json::to_vec(&spec)?)[..12]);
            let known = target.unit(&bound_id(&procedure, &me.keypair.key_id)).is_ok();
            let mut ops = Vec::new();
            if !known {
                let mut p = UnitContent::new(format!("Run: {}", run::show_command(&spec)), "Recorded by `scios run`. Repeat it with `scios rerun`.");
                p.domain = domain.clone();
                p.run = Some(spec);
                ops.push(DiffOp::add_unit(&procedure, UnitKind::Procedure, p));
            }
            let mut f = UnitContent::new(title.clone(), body);
            f.domain = domain;
            f.measurements = output.measurements;
            f.artifacts = artifacts;
            ops.push(DiffOp::add_unit(&finding, UnitKind::Finding, f));
            let procedure = if known { bound_id(&procedure, &me.keypair.key_id) } else { procedure };
            ops.push(DiffOp::add_edge(&procedure, EdgeKind::Produced, &finding, "recorded run"));
            for (ids, kind) in [(supports, EdgeKind::Supports), (challenges, EdgeKind::Challenges), (replicates, EdgeKind::Replicates)] {
                ops.extend(ids.iter().map(|id| DiffOp::add_edge(&finding, kind, id, "")));
            }
            let proposal = propose(&me, title, ops);
            if dry_run {
                return out.show(&proposal, || "dry run: nothing was published".to_string());
            }
            out.outcome(&target.publish(&proposal, &files)?)
        }
        Cmd::Rerun { finding, author, node, allow_exec, dry_run } => {
            let mut target = target(repo, &node)?;
            let me = who(target.store(), &author)?;
            let detail = target.unit(&finding)?;
            let original = &detail.unit;
            let procedure = producing_run(&detail)
                .ok_or_else(|| format!("\"{}\" has no recorded run to repeat", original.title))?;
            let spec = procedure.run.clone().expect("filtered on run");
            eprintln!("{} by {}\nwill run: {}", original.title, procedure.author, run::show_command(&spec));
            for i in &spec.inputs {
                eprintln!("  with {} ({})", i.path, &i.blake3[..12]);
            }
            for (k, v) in &spec.environment {
                eprintln!("  with {k}={v}");
            }
            if !allow_exec && procedure.author_key != me.keypair.key_id {
                eprint!("This is someone else's code and it will have your permissions. Read the inputs first. Run it? [y/N] ");
                io::stderr().flush()?;
                let mut answer = String::new();
                if !io::stdin().is_terminal() || io::stdin().read_line(&mut answer)? == 0 || !answer.trim().eq_ignore_ascii_case("y") {
                    return Err("not run. Pass --allow-exec to skip this question".into());
                }
            }
            let files = spec.inputs.iter().map(|i| target.blob(&i.blake3)).collect::<Res<Vec<_>>>()?;
            let output = run::execute(&spec, &files)?;
            let verdict = quantity::compare_sets(&output.measurements, &original.measurements);
            let (outcome, detail_text) = match &verdict {
                Some(c) => (
                    match c.agreement {
                        Agreement::Consistent => ReplicationOutcome::Reproduced,
                        Agreement::Conflict => ReplicationOutcome::Failed,
                        _ => ReplicationOutcome::Inconclusive,
                    },
                    c.detail.clone(),
                ),
                None => (ReplicationOutcome::Inconclusive, "nothing comparable was measured".to_string()),
            };
            if !out.json {
                print!("{}", lines(&output.measurements, |m| format!("measured {}", format_measurement(m))));
                println!("{}: {detail_text}", outcome.as_str());
            }
            let (artifacts, result_files) = run::artifacts(&output, &spec.results_path);
            let name = slug(&original.title, "rerun");
            let mut f = UnitContent::new(format!("Rerun of: {}", original.title).chars().take(300).collect::<String>(), format!("Same code and inputs. {detail_text}."));
            f.domain = original.domain.clone();
            f.measurements = output.measurements;
            f.artifacts = artifacts;
            let message = format!("Rerun: {}", outcome.as_str());
            let ops = vec![
                DiffOp::add_unit(&name, UnitKind::Finding, f),
                DiffOp::add_edge(&procedure.id, EdgeKind::Produced, &name, "recorded rerun"),
                DiffOp::AddEdge {
                    id: None,
                    source_id: name.clone(),
                    target_id: original.id.clone(),
                    kind: EdgeKind::Replicates,
                    rationale: detail_text,
                    outcome: Some(outcome),
                },
            ];
            let proposal = propose(&me, message, ops);
            if dry_run {
                return out.show(&proposal, || "dry run: nothing was published".to_string());
            }
            out.outcome(&target.publish(&proposal, &result_files)?)
        }
        Cmd::Review { unit, author, node, verdict, checked, competing_interests, text } => {
            let mut target = target(repo, &node)?;
            let me = who(target.store(), &author)?;
            let reviewed = target.unit(&unit)?.unit;
            let name = slug(&reviewed.title, "review");
            let mut c = UnitContent::new(format!("Review: {}", reviewed.title).chars().take(300).collect::<String>(), text);
            c.domain = reviewed.domain.clone();
            c.review = Some(ReviewReport { verdict, checked: checked.into_iter().collect(), competing_interests });
            let ops = vec![DiffOp::add_unit(&name, UnitKind::Review, c), DiffOp::add_edge(&name, EdgeKind::Reviews, &reviewed.id, "")];
            out.outcome(&target.publish(&propose(&me, format!("Review: {}", verdict.as_str()), ops), &[])?)
        }
        Cmd::Criticize { unit, author, node, severity, title, text } => {
            let mut target = target(repo, &node)?;
            let me = who(target.store(), &author)?;
            let criticised = target.unit(&unit)?.unit;
            let name = slug(&title, "crit");
            let mut c = UnitContent::new(title.clone(), text);
            c.domain = criticised.domain.clone();
            c.criticism_severity = Some(severity);
            let ops = vec![DiffOp::add_unit(&name, UnitKind::Criticism, c), DiffOp::add_edge(&name, EdgeKind::Challenges, &criticised.id, "")];
            out.outcome(&target.publish(&propose(&me, title, ops), &[])?)
        }
        Cmd::Retract { unit, author, node, reason } => {
            let mut target = target(repo, &node)?;
            let me = who(target.store(), &author)?;
            out.outcome(&target.publish(&propose(&me, format!("Retract: {reason}"), vec![DiffOp::Retract { id: unit, reason }]), &[])?)
        }
        Cmd::Profile { author, node, name, affiliation, orcid } => {
            let mut target = target(repo, &node)?;
            let me = who(target.store(), &author)?;
            let profile = Profile { display_name: name, affiliation, orcid };
            out.outcome(&target.publish(&propose(&me, "Update profile".into(), vec![DiffOp::SetProfile { profile }]), &[])?)
        }
        Cmd::Vouch { key_id, author, node, statement } => {
            let mut target = target(repo, &node)?;
            let me = who(target.store(), &author)?;
            out.outcome(&target.publish(&propose(&me, "Vouch".into(), vec![DiffOp::Vouch { key_id, statement }]), &[])?)
        }
        Cmd::Validate { file } => {
            let store = open()?;
            let outcome = match parse_file(&file)? {
                Err(errors) => refused(errors),
                Ok(p) => {
                    let key = store.local_identity(&p.author)?.map(|i| i.keypair.key_id).unwrap_or_else(|| "0".repeat(32));
                    let validation = store.prepare_commit(&p, &key)?;
                    CommitOutcome { ok: validation.valid, commit: None, validation }
                }
            };
            if outcome.ok {
                let notes = lines(&outcome.validation.warnings, |w| format!("note {}: {}", w.rule_id, w.message));
                return out.show(&outcome.validation, || format!("{notes}valid"));
            }
            out.outcome(&outcome)
        }
        Cmd::Commit { file, node } => match parse_file(&file)? {
            Err(errors) => out.outcome(&refused(errors)),
            Ok(p) => {
                let mut target = target(repo, &node)?;
                if target.store().local_identity(&p.author)?.is_none() {
                    return Err(format!("no key for \"{}\" here. Create one with `scios id new`", p.author).into());
                }
                out.outcome(&target.publish(&p, &[])?)
            }
        },

        Cmd::Query { search, kind, status, evidence, domain, tag, limit, offset } => {
            let filter = QueryFilter { search, kind, status, evidence, domain, tag, limit: Some(limit), offset: Some(offset), author_key: None };
            let r = open()?.query(&filter)?;
            out.show(&r, || format!("{}{} of {} matching", lines(&r.units, unit_line), r.units.len(), r.total))
        }
        Cmd::Show { id } => {
            let Some(d) = open()?.get_unit_detail(&id)? else { return Err(format!("\"{id}\" not found").into()) };
            out.show(&d, || show_unit(&d))
        }
        Cmd::History { id } => {
            let h = open()?.history(&id)?;
            out.show(&h, || lines(&h, |v| format!("v{}  {}  {}  {}\n    {}", v.version, v.unit.updated_at, &v.commit_id[..12], v.message, v.unit.title)))
        }
        Cmd::Argument { id, format } => {
            let Some(view) = open()?.argument(&id)? else { return Err(format!("\"{id}\" not found").into()) };
            let text = match format.as_str() {
                "markdown" => view.to_markdown(),
                "latex" => view.to_latex(),
                "zenodo" => serde_json::to_string_pretty(&view.to_zenodo())?,
                other => return Err(format!("unknown format \"{other}\": use markdown, latex or zenodo").into()),
            };
            out.show(&view, || text)
        }
        Cmd::Cite { id } => {
            let Some(entry) = open()?.bibtex(&id)? else { return Err(format!("\"{id}\" not found").into()) };
            out.show(&entry, || entry.clone())
        }
        Cmd::Search { text, limit } => {
            let found = open()?.search(&text, limit)?;
            out.show(&found, || show_search(&found))
        }
        Cmd::Question { id } => {
            let Some(view) = open()?.question(&id)? else { return Err(format!("\"{id}\" not found").into()) };
            out.show(&view, || show_question(&view))
        }
        Cmd::Questions { limit } => {
            let all = open()?.list_questions(limit, 0)?;
            out.show(&all, || lines(&all, show_question_line))
        }
        Cmd::Brief { query, hops } => show_brief(&open()?.brief(Some(&query), None, hops)?, &out),
        Cmd::Source { id } => show_brief(&open()?.lookup_source(&id, 1)?, &out),
        Cmd::Dossier { domain } => {
            let d = open()?.dossier(&domain)?;
            out.show(&d, || {
                format!(
                    "{}: {} units\nexplanations:\n{}arguments:\n{}findings: {}\nopen problems:\n{}",
                    d.domain, d.total_units,
                    lines(&d.explanations, |e| format!("  {}  [{}]  {}", e.id, e.status.as_str(), e.title)),
                    lines(&d.arguments, |a| format!("  {}  {}", a.id, a.title)),
                    d.findings.len(),
                    lines(&d.open_problems, |p| format!("  {}  {}", p.id, p.title)),
                )
            })
        }
        Cmd::Frontier { limit } => {
            let f = open()?.frontier(limit)?;
            out.show(&f, || {
                format!(
                    "open debates:\n{}unexplained findings and open problems:\n{}",
                    lines(&f.debates, |d| format!("  {}  {}", d.target_id, d.target_title)),
                    lines(&f.open_problems, |p| format!("  {}  {}", p.id, p.title)),
                )
            })
        }
        Cmd::Queue { author, limit } => {
            let store = open()?;
            let key = who(&store, &author).ok().map(|i| i.keypair.key_id);
            let q = store.review_queue(key.as_deref(), limit)?;
            out.show(&q, || lines(&q, |r| format!("relied on by {:>3}  {}\n    {}", r.relied_on_by, unit_line(&r.unit), r.reason)))
        }
        Cmd::Problems => {
            let p = open()?.problem_situations()?;
            out.show(&p, || lines(&p, |p| format!("[{:?}] {}\n    {}", p.severity, p.title, p.description)))
        }
        Cmd::Conflicts => {
            let c = open()?.conflicts()?;
            out.show(&c, || {
                lines(&c, |c| {
                    format!(
                        "{} of {}: {}\n    {}  {}\n    {}  {}",
                        c.metric, c.subject, c.comparison.detail,
                        format_measurement(&c.measurements[0]), c.titles[0],
                        format_measurement(&c.measurements[1]), c.titles[1]
                    )
                })
            })
        }
        Cmd::Stats => {
            let s = open()?.explanatory_stats()?;
            out.show(&s, || lines(&s, |s| format!("{}  {} supporting, {} open challenges{}", s.title, s.supporting_findings, s.unresolved_challenges, if s.has_falsifiers { "" } else { ", forbids nothing" })))
        }
        Cmd::Contributor { who: None } => {
            let c = open()?.list_contributors()?;
            out.show(&c, || {
                lines(&c, |c| {
                    let same = if c.other_keys_with_handle.is_empty() { "" } else { "  WARNING: other keys use this name" };
                    format!("{}  {} ({}), {} commits{same}", c.key_id, c.handle, c.author_kind.as_str(), c.commits)
                })
            })
        }
        Cmd::Contributor { who: Some(name) } => {
            let Some(c) = open()?.contributor(&name)? else { return Err(format!("\"{name}\" not found").into()) };
            out.show(&c, || {
                let r = &c.record;
                format!(
                    "{} ({})\nkey {}\noriginal work: {}\ntranscribed from literature: {}\nreproduced by others: {}\nreviews given: {}\nreplications done: {}\ncriticisms: {} ({} led to a change)\npeople building on their work: {}\ncredited on: {}\nretracted by themselves: {}",
                    c.summary.handle, c.summary.author_kind.as_str(), c.summary.key_id,
                    r.original_units.iter().map(|(k, n)| format!("{n} {k}")).collect::<Vec<_>>().join(", "),
                    r.extracted_units, r.reproduced_by_others, r.reviews_given, r.replications_done, r.criticisms_made,
                    r.criticisms_that_led_to_change, r.built_on_by, r.credited_on.len(), r.retracted_by_self
                )
            })
        }
        Cmd::Rules => {
            let r = epistemic_rules();
            out.show(&r, || lines(&r, |r| format!("{}  {}\n    {}", r.id, r.name, r.description)))
        }
        Cmd::Log { limit } => {
            let c = open()?.list_commits(limit)?;
            out.show(&c, || {
                lines(&c, |c| {
                    let state = c.not_applied.as_ref().map(|r| format!("\n    NOT APPLIED: {r}")).unwrap_or_default();
                    format!("{}  {}  {}  {}{state}", &c.id[..12], c.payload.created_at, c.payload.author, c.payload.message)
                })
            })
        }

        Cmd::Verify => {
            let r = open()?.verify_integrity()?;
            out.show(&r, || {
                let mut text = format!(
                    "{} commits signed and intact, {} files intact, {} units and links match a full replay\n",
                    r.commits_verified, r.blobs_verified, r.replayed
                );
                if r.not_applied > 0 {
                    text += &format!("{} commit(s) broke a rule and have no effect. See `scios log`\n", r.not_applied);
                }
                if !r.missing_blobs.is_empty() {
                    text += &format!("{} referenced file(s) aren't stored here\n", r.missing_blobs.len());
                }
                text + &lines(&r.errors, |e| format!("PROBLEM: {e}")) + if r.ok { "ok" } else { "FAILED" }
            })?;
            Ok(if r.ok { ExitCode::SUCCESS } else { ExitCode::from(1) })
        }
        Cmd::Rebuild => {
            let n = open()?.rebuild()?;
            out.show(&json!({ "commits": n }), || format!("rebuilt the index from {n} commits"))
        }
        Cmd::Receipt { commit } => {
            let r = open()?.receipt(&commit)?;
            println!("{}", serde_json::to_string_pretty(&r)?);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Trust { action } => {
            let mut store = open()?;
            match action {
                Some(TrustCmd::Add { key_id }) => {
                    if key_id.len() != 32 || !key_id.bytes().all(|b| b.is_ascii_hexdigit()) {
                        return Err("a key ID is 32 hex characters. See `scios contributor`".into());
                    }
                    store.update_config(|c| {
                        if !c.trust_roots.contains(&key_id) {
                            c.trust_roots.push(key_id);
                        }
                    })?
                }
                Some(TrustCmd::Remove { key_id }) => store.update_config(|c| c.trust_roots.retain(|k| *k != key_id))?,
                None => {}
            }
            let c = store.config();
            out.show(&json!({ "trust_roots": c.trust_roots, "vouch_hops": c.vouch_hops }), || {
                if c.trust_roots.is_empty() {
                    "no trust roots: every key's reviews and evidence count".to_string()
                } else {
                    format!("trusted, along with anyone they vouch for up to {} steps away:\n{}", c.vouch_hops, c.trust_roots.join("\n"))
                }
            })
        }
        Cmd::AddMember { handle, key_id, kind } => {
            let mut store = open()?;
            if store.config().members.iter().any(|m| m.handle.eq_ignore_ascii_case(&handle) || m.key_id == key_id) {
                return Err("that handle or key is already a member".into());
            }
            let member = Member { handle, key_id, author_kind: kind, registered_at: format_time(chrono_now()) };
            let shown = member.clone();
            store.update_config(|c| c.members.push(member))?;
            out.show(&shown, || format!("{} can now publish here when this node is served", shown.handle))
        }

        Cmd::Join { url, author } => {
            let store = open()?;
            let me = who(&store, &author)?;
            let member = Remote::new(&url)?.join(&me)?;
            out.show(&member, || format!("{} is registered on {url}. Publish there with --to {url}", me.handle))
        }
        Cmd::Pull { url } => {
            let report = Remote::new(&url)?.pull(&mut open()?)?;
            out.show(&report, || format!("{} new commits, {} already here", report.imported_commits, report.skipped_commits))
        }
        Cmd::Push { url, operator_key } => {
            let n = Remote::new(&url)?.push(&open()?, &operator_key)?;
            out.show(&json!({ "imported_commits": n }), || format!("{n} new commits sent"))
        }
        Cmd::Export { mut since } => {
            let store = open()?;
            loop {
                let page = store.export_bundle(since.as_deref(), 200)?;
                println!("{}", serde_json::to_string(&page)?);
                since = page.next;
                if since.is_none() {
                    return Ok(ExitCode::SUCCESS);
                }
            }
        }
        Cmd::Import { file } => {
            let mut store = open()?;
            let text = read_input(&file)?;
            let mut imported = 0;
            for page in serde_json::Deserializer::from_str(&text).into_iter::<SyncBundle>() {
                imported += store.import_bundle(&page?)?.imported_commits;
            }
            out.show(&json!({ "imported_commits": imported }), || format!("{imported} new commits"))
        }

        Cmd::Mcp => {
            serve_mcp_stdio(&mut open()?)?;
            Ok(ExitCode::SUCCESS)
        }
        #[cfg(unix)]
        Cmd::Daemon { socket } => {
            let store = open()?;
            let socket = socket.unwrap_or_else(|| store.scios_dir().join("scios.sock"));
            scios_proto::serve_unix_daemon(store, &socket)?;
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Serve { host, port, web, open_registration, operator_key, cors_origin, public_host, max_writes_per_minute } => {
            if let Some(web) = web.as_ref().filter(|w| !w.join("index.html").is_file()) {
                return Err(format!("{} has no index.html. Build the web app first", web.display()).into());
            }
            let config = HttpServerConfig {
                host, port, operator_key, open_registration, cors_origin, public_host, web_dir: web, max_writes_per_minute,
            };
            serve_http(open()?, config)?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn chrono_now() -> chrono::DateTime<chrono::Utc> {
    chrono::Utc::now()
}

fn identity(store: &ScienceStore, action: IdCmd, out: &Out) -> Res<ExitCode> {
    let public = |i: &LocalIdentity| json!({ "handle": i.handle, "author_kind": i.author_kind, "key_id": i.keypair.key_id });
    match action {
        IdCmd::New { handle, kind } => {
            if store.local_identity(&handle)?.is_some() {
                return Err(format!("\"{handle}\" already has a key here").into());
            }
            let id = store.ensure_identity(&handle, kind)?;
            out.show(&public(&id), || {
                format!("{handle} ({}) has key {}\nBack it up with `scios id export {handle}`. If it is lost, so is the ability to edit your work.", kind.as_str(), id.keypair.key_id)
            })
        }
        IdCmd::List => {
            let ids = store.local_identities()?;
            out.show(&ids.iter().map(public).collect::<Vec<_>>(), || {
                lines(&ids, |i| format!("{}  {} ({})", i.keypair.key_id, i.handle, i.author_kind.as_str()))
            })
        }
        IdCmd::Export { handle } => {
            let id = store.local_identity(&handle)?.ok_or_else(|| format!("no key for \"{handle}\" here"))?;
            eprintln!("This contains the private key. Anyone who has it can sign as {handle}.");
            println!("{}", serde_json::to_string_pretty(&id)?);
            Ok(ExitCode::SUCCESS)
        }
        IdCmd::Import { file } => {
            let id: LocalIdentity = serde_json::from_str(&read_input(&file)?)?;
            store.save_identity(&id)?;
            out.show(&public(&id), || format!("imported the key of {}", id.handle))
        }
    }
}

fn show_question_line(q: &scios_store::QuestionBrief) -> String {
    format!("{}  [{}]\n    {}\n    {}", q.question.title, q.standing.as_str(), q.summary.join(" "), q.question.id)
}

fn show_search(found: &scios_store::SearchResults) -> String {
    let mut t = lines(&found.corrected, |c| format!("searched for \"{}\" instead of \"{}\"", c.to, c.from));
    t += &lines(&found.unknown, |w| format!("nothing here mentions \"{w}\""));
    if found.loose {
        t += "nothing has all of these words, so these have some of them\n";
    }
    if !found.values.is_empty() {
        t += "values:\n";
        t += &lines(&found.values, |v| format!("  {}  [{}]  {}", format_measurement(&v.measurement), v.unit.evidence.as_str(), v.unit.title));
    }
    t += &lines(&found.questions, show_question_line);
    if !found.others.is_empty() {
        t += "in no question yet:\n";
        t += &lines(&found.others, |u| format!("  {}  [{}]  {}", u.id, u.kind.as_str(), u.title));
    }
    if t.is_empty() { "nothing found".to_string() } else { t }
}

fn show_question(q: &QuestionView) -> String {
    let mut t = format!("{}\n{}\n", q.question.title, q.summary.join(" "));
    if let Some(v) = &q.values {
        t += &format!("\nvalues ({}):\n", v.quantity.unit);
        t += &lines(&v.rows, |r| {
            format!("  {}  [{} · {}]  {}", format_measurement(&r.measurement), if r.repeats.is_some() { "rerun" } else { r.unit.status.as_str() }, r.unit.evidence.as_str(), r.unit.title)
        });
    }
    for a in &q.answers {
        t += &format!("\nanswer [{}]: {}\n  {}\n", a.unit.status.as_str(), a.unit.title, a.unit.id);
        t += &lines(&a.supports, |s| format!("  for: {}", s.unit.title));
        t += &lines(&a.objections, |o| format!("  against ({}): {}", if o.open { "open" } else { "answered" }, o.unit.title));
        t += &lines(&a.unit.forbids, |f| format!("  would be wrong if: {f}"));
    }
    t += &lines(&q.arguments, |a| format!("\nargument: {}\n  {}", a.title, a.id));
    t
}

fn show_brief(b: &TopicBrief, out: &Out) -> Res<ExitCode> {
    out.show(b, || {
        format!(
            "{}: {} units\nexplanations:\n{}arguments:\n{}findings:\n{}open problems:\n{}",
            b.label, b.total_units,
            lines(&b.explanations, |e| format!("  {}  [{} · {}]  {}", e.id, e.status.as_str(), e.evidence.as_str(), e.title)),
            lines(&b.arguments, |a| format!("  {}  {}", a.id, a.title)),
            lines(&b.findings, |f| format!("  {}  [{}]  {}", f.id, f.evidence.as_str(), f.title)),
            lines(&b.open_problems, |p| format!("  {}  {}", p.id, p.title)),
        )
    })
}

fn show_unit(d: &scios_store::UnitDetail) -> String {
    let u = &d.unit;
    let mut t = format!(
        "{}\n{}\n{} · {} · {}  v{}\nby {} ({}, key {})\n\n{}\n\n",
        u.title, u.id, u.kind.as_str(), u.status.as_str(), u.evidence.as_str(), u.version,
        u.author, u.author_kind.as_str(), u.author_key, u.body
    );
    t += &lines(&u.trust.reasons, |r| format!("why: {r}"));
    t += &lines(&u.measurements, |m| format!("measured: {}", format_measurement(m)));
    t += &lines(&u.forbids, |f| format!("would be wrong if: {f}"));
    if let Some(run) = &u.run {
        t += &format!("runs: {}\n", run::show_command(run));
    }
    for s in &u.sources {
        t += &format!("source: {}:{} {}\n", s.scheme, s.id, s.title.as_deref().unwrap_or(""));
        if let Some(q) = &s.quote {
            t += &format!("    \"{q}\"\n");
        }
    }
    let mut seen = BTreeSet::new();
    for (links, arrow) in [(&d.incoming, "<-"), (&d.outgoing, "->")] {
        for l in links {
            seen.insert(&l.unit.id);
            t += &format!("{arrow} {}  {}\n", l.edge.kind.as_str(), unit_line(&l.unit));
        }
    }
    t += &lines(&d.cited_by, |a| format!("cited by: {}", unit_line(a)));
    let rests = d.downstream_dependents.iter().filter(|x| !seen.contains(&x.id)).count();
    if rests > 0 {
        t += &format!("{rests} more unit(s) rest on this indirectly\n");
    }
    t
}

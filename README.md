# science-os

A fast, post-quantum, headless Rust kernel for continuous hard-science knowledge—completely decoupled from any UI or web frontend.

## Core Design Principles

1. **Exploratory-First (`X → Y → Z`):**
   Most real science is exploratory rather than linear hypothesis-testing. `procedure -> produced -> finding -> relates_to -> Z` (including negative replications, dead ends, anomalies, and raw measurements) commits cleanly with zero gatekeeping friction.
2. **Deutschian Critical Rationalism (*The Beginning of Infinity*):**
   - **Fallibilism:** There is no `confirmed` or `proven` status. Explanations live as `conjecture`, `surviving`, `contested`, `superseded`, or `refuted`.
   - **Conjecture → Criticism → Error Correction:** `criticism` is a first-class unit with `minor | substantive | fatal` severity. Unresolved findings or fatal criticisms block an explanation from claiming `surviving` until resolved (`resolves`) or superseded (`supersedes`).
   - **Hard-to-Vary Explanations:** Explanations state `scope`, `assumptions`, and `forbids` (falsifiable predictions), with objective non-gameable graph statistics via `explanatory_stats`.
3. **Post-Quantum Merkle DAG + SQLite WAL / FTS5 Index:**
   - Every unit, edge, and multi-parent diff commit is canonically hashed with **BLAKE3**.
   - Commits are signed with **NIST FIPS 204 ML-DSA-65** post-quantum signatures (auto-generated `0600` default keypair plus per-contributor keypairs and BLAKE3-hashed personal Bearer tokens).
   - Immutable objects live in `.scios/objects/<prefix>/<hash>.json`, chained to `.scios/HEAD`, indexed in `.scios/index.sqlite` (WAL + FTS5 full-text search with stop-word filtering & BM25 fallback), and verified end-to-end via `scios verify`.

## Data Model

- **6 Unit Kinds:** `problem`, `procedure`, `finding`, `explanation`, `criticism`, `artifact`
- **7 Edge Kinds:** `produced`, `supports`, `challenges`, `resolves`, `supersedes`, `depends_on`, `relates_to`
- **Structured Grounding:** `Measurement { metric, value, uncertainty, unit, conditions }` and `SourceRef { scheme, id, title, url }` (arXiv IDs, DOIs, GitHub, Zenodo, URLs).
- **Deterministic Rule VM (`R1`–`R6`):** topology & fallibilist status checks, unresolved-challenge blocks, empirical-risk checks, hard-to-vary lints, provenance & domain policies, and downstream `depends_on` impact propagation warnings.

## Workspace Crates

- `crates/scios-core`: Zero-I/O data model, BLAKE3 canonical hashing, NIST FIPS 204 ML-DSA-65 crypto, deterministic Rule VM (`R1`–`R6`), dynamic `TopicBrief` / `FrontierSnapshot` / `DomainDossier` builders, and problem/stats detection.
- `crates/scios-store`: Content-addressed `.scios/objects/` Merkle store, SQLite WAL + FTS5 index, `lookup_source`, per-contributor ML-DSA-65 key & Bearer token storage, federated `SyncBundle` export/import, and full integrity verifier.
- `crates/scios-proto`: Stdio MCP server (`2024-11-05`, **16 tools**), local Unix domain socket JSON-RPC 2.0 daemon (`0600`), and hardened hosted HTTP server (`serve`) with socket timeouts, connection caps, sliding-window rate limiting, CORS, and SSE.
- `crates/scios-cli`: Standalone `scios` CLI binary.

## Quick Start

```bash
cargo test --workspace
cargo build --release

# Initialize and seed a hard-science repository
./target/release/scios --repo ./my-lab init --seed
./target/release/scios --repo ./my-lab status
./target/release/scios --repo ./my-lab verify
./target/release/scios --repo ./my-lab frontier
./target/release/scios --repo ./my-lab brief --query "Does LK-99 superconduct?"
./target/release/scios --repo ./my-lab source 2307.12008
./target/release/scios --repo ./my-lab problems
./target/release/scios --repo ./my-lab stats
```

### Manage Contributors & Keys

```bash
./target/release/scios --repo ./my-lab contributor register \
  --handle feynman-lab --kind human --affiliation "Caltech Physics"
./target/release/scios --repo ./my-lab contributor list
```

## Headless Interfaces

- **MCP (stdio, 16 tools):**
  ```bash
  ./target/release/scios --repo ./my-lab mcp
  ```
  Tools: `query_graph`, `get_unit`, `get_domain_dossier`, `get_brief`, `get_frontier`, `lookup_source`, `register_contributor`, `find_problems`, `explanatory_stats`, `list_rules`, `list_commits`, `verify_integrity`, `validate_diff`, `submit_diff`, `export_bundle`, `import_bundle`.

- **Local Unix Socket Daemon (JSON-RPC 2.0):**
  ```bash
  ./target/release/scios --repo ./my-lab daemon
  # Listens at ./my-lab/.scios/scios.sock (mode 0600)
  ```

- **Hosted Multi-User HTTP + Remote MCP + Sync + SSE Server:**
  ```bash
  ./target/release/scios --repo ./my-lab serve \
    --host 0.0.0.0 --port 8080 \
    --api-key YOUR_OPERATOR_TOKEN \
    --cors-origin https://your-domain.example \
    --max-writes-per-minute 30
  ```
  Endpoints: `GET /health`, `GET /api/frontier`, `GET /api/brief?q=...`, `GET /api/source?id=...`, `GET /api/dossier/<domain>`, `POST /api/auth/register`, `GET /api/auth/me`, `POST /rpc`, `POST /mcp`, `POST /sync/pull`, `POST /sync/push`, `GET /events` (SSE).

## License

Dual-licensed under MIT OR Apache-2.0.

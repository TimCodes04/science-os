# science-os

A place to publish scientific claims so that others can check them, build on them and trust them for a stated reason.

Papers survive because they provide four things: credit, trusted review, a full argument and a permanent record. A database of claims that lacks them won't replace papers. science-os provides all four for each claim, and tries to make contributing cheaper than writing a paper.

| Papers give you | Here |
|---|---|
| **Credit** | Every contribution is signed by its author's own key. Findings, reviews, replications and criticisms all count, with [CRediT](https://credit.niso.org/) roles for co-authors. `scios contributor` shows the record as counts, never as a score. |
| **Trusted review** | Reviews are signed, say what was checked, and declare competing interests. A review only counts for the version it was written about, and only if the reviewer is independent. Each node chooses whose reviews count. |
| **A full argument** | An argument is prose whose steps cite claims. It always shows the current state of those claims, including objections it doesn't mention. It exports to Markdown, LaTeX and Zenodo metadata. |
| **A permanent record** | The log of signed commits is the only source of truth. Anyone can copy it and check every signature without trusting the server. Nothing is deleted: edits add versions, and retractions stay visible. |

## Try it

```bash
cargo build --release
```

```bash
examples/percolation/demo.sh
```

The demo takes about ten seconds. Three example people measure the percolation threshold of a square lattice, replicate it with an unrelated program, re-run it, review it and argue about it. Every number is computed on your machine.

It ends with an open question. An 8×8 lattice gives a different threshold, so the claim is contested. Is it refuted, or is a small lattice a different subject? The graph shows the disagreement. Settling it is up to you.

For real data, load what 136 papers say about the expansion of the universe. [examples/hubble](examples/hubble/README.md) says how it was made and what it can't tell you.

```bash
examples/hubble/demo.sh
```

## Publish by doing the work

```bash
scios init
```

```bash
scios id new ana
```

```bash
scios run --title "Threshold of the square lattice" --input perc.py -- python3 perc.py
```

`scios run` executes your command in an empty folder with only the files you declared. The command writes its measurements to `results.json`:

```json
[{"metric": "p_c", "value": 0.5922, "uncertainty": 0.0012, "unit": "1", "subject": "square lattice"}]
```

The command, inputs, output and numbers are signed and published together. Anyone can repeat the run:

```bash
scios rerun <finding>
```

> **`rerun` executes someone else's code with your permissions.** It is not a sandbox. It shows you the command and asks first. Read the inputs, or use a container.

Re-running the same code would repeat the same bug, so it is recorded but does not make a finding *reproduced*. That takes different work, published with `scios run --replicates <finding>`.

## Ask a question

Units and links are how knowledge is stored. Questions are how it is read.

```bash
scios search "what is the percolation threshold of a square lattice"
```

```bash
scios search "critical temperature above 77 K, reproduced"
```

```bash
scios question threshold-question
```

A question is a `problem` unit. If it says which quantity it asks for (`asks`: metric, subject and unit), every published measurement of that quantity joins it, even when its author never linked it. The answer you see is counted from the graph, never written by a model: the values and whether they agree, the rival explanations, and what speaks for and against each.

- Search handles word forms, typos, half-typed words, Greek letters, and abbreviations that the texts themselves define. It tells you when it corrected a word or found no mention of one.
- Other wordings of a question go in `also_called`. It has no notion of meaning beyond that: two words nobody connected stay unconnected.
- If the same question was asked twice, `supersedes` merges them. Only the author of the replaced question or someone the node trusts can do that; from anyone else it shows as a proposal. The same goes for replacing an old result with a newer one.
- The number of σ between two values assumes independent errors. Results that share data or calibration are closer than it says.

## Nobody sets a status

Status and evidence are computed from the graph, and every unit shows the reasons.

- **Evidence**: unreviewed, reviewed, reproduced, disputed or retracted.
- **Explanations**: conjecture, surviving, contested, refuted or superseded. An explanation that doesn't say what would prove it wrong stays a conjecture.
- Contradicting evidence is always accepted. Rules reject malformed contributions, not inconvenient ones.
- Measurements of the same quantity and subject are compared automatically, across units and with their errors. Null results are limits with a confidence level, so "below 2 K" and "1.5 ± 0.1 K" don't conflict.
- When a claim is challenged, edited or retracted, everything resting on it is flagged.

Independent means a different key, no declared competing interest, no shared affiliation and no shared credit.

`scios rules` lists every rule.

## Whose evidence counts

Keys are free, so one person can make many. Without trust roots, every key counts, which is fine for a private repository and wrong for a public one. On a shared node, name the people you know:

```bash
scios trust add <key-id>
```

People they vouch for (`scios vouch`) then count too, up to two steps away. Everyone else can still publish. Their work is shown, but doesn't change the evidence level.

## Work together

```bash
scios serve --web ../science-os-web/dist --open-registration
```

This serves the [web app](https://github.com/TimCodes04/science-os-web), JSON-RPC (`/rpc`), MCP (`/mcp`) and sync. Other people then join and publish with their own keys, which never leave their machines:

```bash
scios join https://node.example
```

```bash
scios run --to https://node.example --title "…" --input analysis.py -- python3 analysis.py
```

```bash
scios pull https://node.example
```

The server prepares a commit, the client checks that it says what was asked for, signs it and sends it back. The server never signs for anyone.

Before you expose a node: it speaks plain HTTP, so put a TLS proxy in front and pass `--public-host`. Everything on it can be read by anyone who can reach it.

### Agents

```json
{ "mcpServers": { "science-os": { "command": "scios", "args": ["--repo", "/path/to/repo", "mcp"] } } }
```

Agents follow the same rules, sign with their own keys and are always labelled as agents. An agent's review is shown separately and never makes a claim *reviewed*.

## How it is stored

```
.scios/commits/   signed commits, one file each. Back these up.
.scios/blobs/     inputs and results, named by their BLAKE3 hash. Back these up too.
.scios/keys/      private keys, readable only by you. Never committed or synced.
.scios/index.sqlite   a cache. `scios rebuild` recreates it.
```

A commit is the exact text its author signed. Its ID is the BLAKE3 hash of that text, and the signature is ML-DSA-65 (FIPS 204). `scios verify` checks every hash and signature, then replays the log and compares the result with the index. `scios receipt` gives a signed statement of when a node first held a commit, which is better evidence of priority than a date the author chose.

| Crate | What it does |
|---|---|
| `scios-core` | Model, rules, units, status, arguments. No I/O. |
| `scios-store` | Commits, files, index, queries. |
| `scios-proto` | RPC, MCP, HTTP. |
| `scios-cli` | The `scios` command. |

## What it doesn't do

- **It can't make a community use it.** The software lowers the cost of contributing and gives credit for it. Whether researchers and their employers value that credit has not been tested.
- **It doesn't know who people are.** Names, affiliations and ORCIDs are self-declared. Trust comes from vouching.
- **It doesn't mint DOIs.** Export Zenodo metadata and deposit the argument there if you need one.
- **It can't judge whether a review is good**, only whether it is signed, independent and about the current version.
- **ML-DSA-65 comes from the `fips204` crate**, which has not been independently audited here.
- **Repositories from version 0.1 don't open.** Their commits weren't reliably signed by their authors, so they can't be converted honestly. Publish the work again under your own key.

## Development

```bash
cargo test --workspace
```

Licensed under MIT or Apache-2.0, at your choice.

use std::io::{self, BufRead, Write};

use serde_json::{json, Value};

use scios_store::ScienceStore;

use crate::rpc::{dispatch_rpc, JsonRpcRequest, JsonRpcResponse};

pub fn mcp_tools_schema() -> Value {
    let diff_proposal_schema = json!({
        "type": "object",
        "required": ["author", "message", "operations"],
        "properties": {
            "author": { "type": "string" },
            "author_kind": { "type": "string", "enum": ["human", "agent", "system"] },
            "message": { "type": "string" },
            "operations": {
                "type": "array",
                "minItems": 1,
                "items": {
                    "type": "object",
                    "required": ["op"],
                    "properties": {
                        "op": { "type": "string", "enum": ["add_unit", "update_unit", "add_edge", "remove_edge"] }
                    }
                }
            }
        }
    });

    json!([
        {
            "name": "query_graph",
            "description": "Query the Science OS Merkle DAG using indexed SQL and SQLite FTS5 full-text search.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["problem", "procedure", "finding", "explanation", "criticism", "artifact"] },
                    "status": { "type": "string", "enum": ["active", "resolved", "conjecture", "surviving", "contested", "superseded", "refuted", "archived"] },
                    "domain": { "type": "string" },
                    "search": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500 },
                    "offset": { "type": "integer", "minimum": 0 }
                }
            }
        },
        {
            "name": "get_unit",
            "description": "Inspect a single scientific unit, its 1-hop typed edges (produced, supports, challenges, resolves, supersedes, depends_on, relates_to), and downstream impact lineage.",
            "inputSchema": {
                "type": "object",
                "required": ["id"],
                "properties": { "id": { "type": "string" } }
            }
        },
        {
            "name": "get_domain_dossier",
            "description": "Retrieve pure structural graph dossier for a domain: surviving explanations, active conjectures, quantitative findings, debates, open problems, and cross-domain links.",
            "inputSchema": {
                "type": "object",
                "properties": { "domain": { "type": "string" } }
            }
        },
        {
            "name": "get_brief",
            "description": "Compile a category-free dynamic living brief over a 1–2 hop subgraph anchored on an FTS5 natural-language query or focal unit_id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "unit_id": { "type": "string" },
                    "hops": { "type": "integer", "minimum": 1, "maximum": 2 }
                }
            }
        },
        {
            "name": "get_frontier",
            "description": "Return the live cross-science frontier: active debates, unexplained findings & open problems, recent signed commits, and emergent concept tags.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50 }
                }
            }
        },
        {
            "name": "lookup_source",
            "description": "Look up all scientific units referencing an external paper (arXiv ID, DOI, or URL) and compile its live post-publication brief.",
            "inputSchema": {
                "type": "object",
                "required": ["id"],
                "properties": {
                    "id": { "type": "string" },
                    "hops": { "type": "integer", "minimum": 1, "maximum": 2 }
                }
            }
        },
        {
            "name": "register_contributor",
            "description": "Register a researcher or agent handle with a dedicated ML-DSA-65 post-quantum keypair and personal bearer token.",
            "inputSchema": {
                "type": "object",
                "required": ["handle"],
                "properties": {
                    "handle": { "type": "string" },
                    "author_kind": { "type": "string", "enum": ["human", "agent", "system"] },
                    "affiliation": { "type": "string" },
                    "orcid": { "type": "string" }
                }
            }
        },
        {
            "name": "find_problems",
            "description": "Detect unresolved challenges, unexplained findings, easy-to-vary explanations, cross-domain bridges, and open problems.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "explanatory_stats",
            "description": "Return objective, non-gameable graph statistics for every explanation (domains connected, supporting findings, unresolved challenges, falsifiers).",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "list_rules",
            "description": "List deterministic epistemic validation rules enforced on incoming diffs.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "list_commits",
            "description": "List recent BLAKE3 + ML-DSA-65 signed commits in the Merkle DAG.",
            "inputSchema": {
                "type": "object",
                "properties": { "limit": { "type": "integer", "minimum": 1, "maximum": 200 } }
            }
        },
        {
            "name": "verify_integrity",
            "description": "Verify BLAKE3 Merkle DAG hashes and NIST FIPS 204 ML-DSA-65 post-quantum commit signatures on disk.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "validate_diff",
            "description": "Dry-run a DiffProposal against the epistemic rule VM and domain policies without mutating the repository.",
            "inputSchema": diff_proposal_schema
        },
        {
            "name": "submit_diff",
            "description": "Atomically commit and ML-DSA-65 sign a continuous scientific diff if all error-level epistemic rules pass.",
            "inputSchema": diff_proposal_schema
        },
        {
            "name": "export_bundle",
            "description": "Export signed commits and objects for federated DAG synchronization.",
            "inputSchema": {
                "type": "object",
                "properties": { "since_commit": { "type": "string" } }
            }
        },
        {
            "name": "import_bundle",
            "description": "Verify BLAKE3 + ML-DSA-65 signatures and import a federated SyncBundle.",
            "inputSchema": { "type": "object" }
        }
    ])
}

pub fn serve_mcp_stdio(store: &mut ScienceStore) -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());

    for line_res in stdin.lock().lines() {
        let line = line_res?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let req: JsonRpcRequest = match serde_json::from_str(trimmed) {
            Ok(r) => r,
            Err(e) => {
                let resp =
                    JsonRpcResponse::err(Value::Null, -32700, format!("Parse error: {e}"), None);
                serde_json::to_writer(&mut out, &resp)?;
                out.write_all(b"\n")?;
                out.flush()?;
                continue;
            }
        };

        let Some(id) = req.id.clone() else {
            continue;
        };

        let response = match req.method.as_str() {
            "initialize" => JsonRpcResponse::ok(
                id,
                json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": {
                        "name": "science-os",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            ),
            "ping" => JsonRpcResponse::ok(id, json!({})),
            "tools/list" => JsonRpcResponse::ok(id, json!({ "tools": mcp_tools_schema() })),
            "tools/call" => {
                let params = req.params.unwrap_or_else(|| json!({}));
                let tool_name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let arguments = params.get("arguments").cloned().unwrap_or_else(|| json!({}));

                let rpc_method = match tool_name {
                    "submit_diff" => "commit_diff",
                    other => other,
                };

                match dispatch_rpc(store, rpc_method, arguments) {
                    Ok(val) => {
                        let is_error = tool_name == "submit_diff"
                            && val.get("ok").and_then(|v| v.as_bool()) == Some(false);
                        let text =
                            serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string());
                        JsonRpcResponse::ok(
                            id,
                            json!({
                                "isError": is_error,
                                "content": [{ "type": "text", "text": text }]
                            }),
                        )
                    }
                    Err(err) => JsonRpcResponse::ok(
                        id,
                        json!({
                            "isError": true,
                            "content": [{ "type": "text", "text": err.message }]
                        }),
                    ),
                }
            }
            other => JsonRpcResponse::err(id, -32601, format!("Method not found: {other}"), None),
        };

        serde_json::to_writer(&mut out, &response)?;
        out.write_all(b"\n")?;
        out.flush()?;
    }

    Ok(())
}

use serde_json::{json, Value};

use scios_core::*;

fn names<T: Copy>(all: &[T], text: impl Fn(&T) -> &'static str) -> Vec<&'static str> {
    all.iter().map(text).collect()
}

macro_rules! choices {
    ($t:ty) => {
        json!({ "type": "string", "enum": names(<$t>::ALL, |v| v.as_str()) })
    };
}

fn object(required: &[&str], properties: Value) -> Value {
    json!({ "type": "object", "required": required, "properties": properties, "additionalProperties": false })
}

fn text(description: &str) -> Value {
    json!({ "type": "string", "description": description })
}

fn list(items: Value) -> Value {
    json!({ "type": "array", "items": items })
}

fn content_properties() -> serde_json::Map<String, Value> {
    let number = json!({ "type": "number" });
    let string = json!({ "type": "string" });
    let measurement = object(
        &["metric", "value", "unit"],
        json!({
            "metric": text("Quantity, e.g. critical_temperature"),
            "value": number,
            "unit": text("Standard unit, e.g. K, mOhm*cm, m/s. Use 1 if dimensionless"),
            "uncertainty": { "type": "number", "description": "One standard deviation, statistical" },
            "uncertainty_minus": { "type": "number", "description": "Downward error, only if it differs from the upward one, as in 70 +12 -8" },
            "systematic": { "type": "number", "description": "One standard deviation, systematic" },
            "bound": choices!(Bound),
            "confidence": { "type": "number", "description": "Confidence level of a limit, e.g. 0.95" },
            "samples": { "type": "integer", "minimum": 1 },
            "subject": text("What was measured. Values are only compared for the same subject"),
            "parameters": list(object(&["name", "value", "unit"], json!({ "name": string, "value": number, "unit": string }))),
            "conditions": string
        }),
    );
    let Value::Object(map) = json!({
        "title": text("One claim, stated so it could be wrong"),
        "body": string,
        "domain": string,
        "tags": list(string.clone()),
        "also_called": list(text("Another name or wording people search for, e.g. H0")),
        "asks": object(&["metric", "subject", "unit"], json!({
            "metric": text("For problems: the quantity whose value would answer it. Measurements of it join the question by themselves"),
            "subject": string, "unit": text("Unit to show values in")
        })),
        "scope": text("Where the claim applies"),
        "assumptions": list(string.clone()),
        "forbids": list(text("An observation that would prove this explanation wrong")),
        "criticism_severity": choices!(CriticismSeverity),
        "measurements": list(measurement),
        "artifacts": list(object(&["label", "kind", "uri"], json!({ "label": string, "kind": string, "uri": string, "blake3": string }))),
        "sources": list(object(&["scheme", "id"], json!({
            "scheme": text("arxiv, doi, url, github or zenodo"), "id": string, "title": string, "url": string,
            "locator": text("Where in the source, e.g. Fig. 3"),
            "quote": text("Verbatim passage. Required when origin is extracted")
        }))),
        "origin": choices!(Origin),
        "credits": list(object(&["name", "roles"], json!({
            "name": string, "key_id": string, "orcid": string, "affiliation": string, "roles": list(choices!(CreditRole))
        }))),
        "review": object(&["verdict", "checked", "competing_interests"], json!({
            "verdict": choices!(ReviewVerdict), "checked": list(choices!(ReviewAspect)),
            "competing_interests": text("\"none\", or a description")
        })),
        "run": object(&["command", "results_path"], json!({
            "command": list(string.clone()),
            "inputs": list(object(&["path", "blake3"], json!({ "path": string, "blake3": string }))),
            "results_path": string,
            "environment": { "type": "object", "additionalProperties": { "type": "string" } }
        })),
        "sections": list(object(&["heading", "text"], json!({
            "heading": string, "text": string, "cites": list(text("ID of a unit this step rests on"))
        }))),
        "metadata": { "type": "object" }
    }) else {
        unreachable!("a literal object")
    };
    map
}

fn proposal() -> Value {
    let operation = |name: &str, required: &[&str], mut properties: Value, with_content: bool| {
        properties["op"] = json!({ "const": name });
        if with_content {
            properties.as_object_mut().expect("object literal").extend(content_properties());
        }
        let required: Vec<&str> = ["op"].iter().chain(required).copied().collect();
        object(&required, properties)
    };
    let id = text("Short name such as exp_tc_2026, or a full ID");
    object(
        &["author", "message", "operations"],
        json!({
            "author": string_schema(),
            "author_kind": choices!(AuthorKind),
            "message": string_schema(),
            "operations": { "type": "array", "minItems": 1, "items": { "oneOf": [
                operation("add_unit", &["kind", "title", "body"], json!({ "id": id, "kind": choices!(UnitKind) }), true),
                operation("update_unit", &["id"], json!({ "id": id }), true),
                operation("retract", &["id", "reason"], json!({ "id": id, "reason": string_schema() }), false),
                operation("add_edge", &["source_id", "target_id", "kind"], json!({
                    "id": id, "source_id": id, "target_id": id, "kind": choices!(EdgeKind), "rationale": string_schema(),
                    "outcome": choices!(ReplicationOutcome)
                }), false),
                operation("remove_edge", &["id"], json!({ "id": id }), false),
                operation("set_profile", &["profile"], json!({ "profile": object(&[], json!({
                    "display_name": string_schema(), "affiliation": string_schema(), "orcid": string_schema()
                })) }), false),
                operation("vouch", &["key_id", "statement"], json!({ "key_id": string_schema(), "statement": string_schema() }), false),
                operation("revoke_vouch", &["key_id"], json!({ "key_id": string_schema() }), false)
            ] } }
        }),
    )
}

fn string_schema() -> Value {
    json!({ "type": "string" })
}

/// MCP tool list. `signs_locally` is true where the node can use local keys.
pub fn tools(signs_locally: bool) -> Value {
    let limit = |max: usize| json!({ "type": "integer", "minimum": 1, "maximum": max });
    let hops = json!({ "type": "integer", "minimum": 1, "maximum": 2 });
    let none = || object(&[], json!({}));
    let by_id = || object(&["id"], json!({ "id": text("Unit ID or unambiguous short name") }));
    let mut out = vec![
        ("search", "Start here. Finds the questions a search bears on, with where each stands, and reported values in a range: \"critical temperature above 77 K, reproduced\".", object(&["text"], json!({ "text": string_schema(), "limit": limit(50) }))),
        ("get_question", "Everything known about a question: measured values, rival answers, what speaks for and against each.", by_id()),
        ("list_questions", "Questions, latest activity first.", object(&[], json!({ "limit": limit(100), "offset": { "type": "integer", "minimum": 0 } }))),
        ("query_graph", "Search and filter units. `total` says how many match beyond `limit`.", object(&[], json!({
            "kind": choices!(UnitKind), "status": choices!(UnitStatus), "evidence": choices!(EvidenceLevel),
            "domain": string_schema(), "tag": string_schema(), "author_key": string_schema(), "search": string_schema(),
            "limit": limit(1000), "offset": { "type": "integer", "minimum": 0 }
        }))),
        ("get_unit", "One unit with its status, the reasons for that status, its links, and everything that rests on it.", by_id()),
        ("get_history", "Every published version of a unit.", by_id()),
        ("get_argument", "Render an argument against the current state of what it cites, with open concerns.", object(&["id"], json!({
            "id": string_schema(), "format": { "type": "string", "enum": ["json", "markdown", "latex", "zenodo"] }
        }))),
        ("get_citation", "BibTeX entry for a unit.", by_id()),
        ("get_domain_dossier", "Explanations, findings, debates and open problems of a field.", object(&[], json!({ "domain": string_schema() }))),
        ("get_brief", "What is known around a search or a unit.", object(&[], json!({ "query": string_schema(), "unit_id": string_schema(), "hops": hops }))),
        ("get_frontier", "Open debates, unexplained findings, open problems and recent commits.", object(&[], json!({ "limit": limit(100) }))),
        ("lookup_source", "What happened to a paper's claims since publication, by arXiv ID, DOI or URL.", object(&["id"], json!({ "id": string_schema(), "hops": hops }))),
        ("review_queue", "Unreviewed work, most relied-on first.", object(&[], json!({ "reviewer_key": string_schema(), "limit": limit(200) }))),
        ("find_problems", "Open challenges, conflicting measurements, weakened dependencies, unexplained findings.", object(&[], json!({ "limit": limit(1000) }))),
        ("find_conflicts", "Pairs of findings that report different values for the same quantity.", none()),
        ("explanatory_stats", "Raw counts for each explanation.", none()),
        ("list_contributors", "Everyone who has published here.", none()),
        ("get_contributor", "What a person contributed, including reviews and replications.", by_id()),
        ("list_rules", "The rules every commit is checked against.", none()),
        ("list_commits", "Recent signed commits.", object(&[], json!({ "limit": limit(1000) }))),
        ("get_receipt", "Signed statement of when this node first held a commit.", by_id()),
        ("verify_integrity", "Check every signature and replay the whole log.", none()),
        ("validate_diff", "Check a proposal without publishing it.", proposal()),
        ("prepare_commit", "Get the exact text to sign for a proposal.", object(&["key_id", "proposal"], json!({
            "key_id": string_schema(), "proposal": proposal()
        }))),
        ("submit_commit", "Publish a commit you signed.", object(&["commit"], json!({
            "commit": object(&["id", "payload", "signature"], json!({ "id": string_schema(), "payload": string_schema(), "signature": { "type": "object" } })),
            "blobs": list(object(&["blake3", "hex"], json!({ "blake3": string_schema(), "hex": string_schema() })))
        }))),
    ];
    if signs_locally {
        out.push(("submit_diff", "Publish a proposal, signed with this agent's own key. Status can't be set: add evidence instead.", proposal()));
    }
    out.into_iter()
        .map(|(name, description, schema)| json!({ "name": name, "description": description, "inputSchema": schema }))
        .collect()
}

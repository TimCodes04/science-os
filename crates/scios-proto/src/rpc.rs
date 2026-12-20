use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use scios_core::{AuthorKind, DiffProposal, SyncBundle, UnitKind, UnitStatus};
use scios_store::{QueryFilter, ScienceStore};

mod serde_helpers {
    use super::*;

    #[derive(Deserialize)]
    pub struct QueryParams {
        pub kind: Option<UnitKind>,
        pub status: Option<UnitStatus>,
        pub domain: Option<String>,
        pub search: Option<String>,
        pub limit: Option<usize>,
        pub offset: Option<usize>,
    }

    #[derive(Deserialize)]
    pub struct IdParam {
        pub id: String,
    }

    #[derive(Deserialize)]
    pub struct DomainParam {
        #[serde(default = "default_domain")]
        pub domain: String,
    }

    #[derive(Deserialize)]
    pub struct BriefParam {
        #[serde(default)]
        pub query: Option<String>,
        #[serde(default)]
        pub unit_id: Option<String>,
        #[serde(default = "default_hops")]
        pub hops: usize,
    }

    #[derive(Deserialize)]
    pub struct SourceParam {
        pub id: String,
        #[serde(default = "default_hops")]
        pub hops: usize,
    }

    #[derive(Deserialize)]
    pub struct RegisterContributorParam {
        pub handle: String,
        #[serde(default = "default_human")]
        pub author_kind: AuthorKind,
        #[serde(default)]
        pub affiliation: Option<String>,
        #[serde(default)]
        pub orcid: Option<String>,
    }

    fn default_human() -> AuthorKind {
        AuthorKind::Human
    }

    fn default_hops() -> usize {
        1
    }

    #[derive(Deserialize)]
    pub struct FrontierParam {
        #[serde(default = "default_frontier_limit")]
        pub limit: usize,
    }

    fn default_frontier_limit() -> usize {
        12
    }

    fn default_domain() -> String {
        "all".to_string()
    }

    #[derive(Deserialize)]
    pub struct LimitParam {
        #[serde(default = "default_limit")]
        pub limit: usize,
    }

    fn default_limit() -> usize {
        25
    }

    #[derive(Deserialize)]
    pub struct SinceParam {
        #[serde(default)]
        pub since_commit: Option<String>,
    }
}

#[derive(Debug, Deserialize)]
pub struct JsonRpcRequest {
    #[allow(dead_code)]
    pub jsonrpc: Option<String>,
    #[serde(default)]
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Option<Value>,
}

#[derive(Debug, Serialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: &'static str,
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

#[derive(Debug, Serialize)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl JsonRpcResponse {
    pub fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: Value, code: i64, message: impl Into<String>, data: Option<Value>) -> Self {
        Self {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(JsonRpcError {
                code,
                message: message.into(),
                data,
            }),
        }
    }
}

pub fn dispatch_rpc(
    store: &mut ScienceStore,
    method: &str,
    params: Value,
) -> Result<Value, JsonRpcError> {
    dispatch_rpc_as(store, method, params, None)
}

pub fn dispatch_rpc_as(
    store: &mut ScienceStore,
    method: &str,
    params: Value,
    contributor_handle: Option<&str>,
) -> Result<Value, JsonRpcError> {
    match method {
        "health" => {
            let status = store.status().map_err(internal_err)?;
            serde_json::to_value(status).map_err(internal_err)
        }
        "query_graph" => {
            let parsed: serde_helpers::QueryParams =
                serde_json::from_value(if params.is_null() { json!({}) } else { params })
                    .map_err(invalid_params)?;
            let filter = QueryFilter {
                kind: parsed.kind,
                status: parsed.status,
                domain: parsed.domain,
                search: parsed.search,
                limit: parsed.limit,
                offset: parsed.offset,
            };
            let snap = store.query(&filter).map_err(internal_err)?;
            serde_json::to_value(snap).map_err(internal_err)
        }
        "get_unit" => {
            let parsed: serde_helpers::IdParam =
                serde_json::from_value(params).map_err(invalid_params)?;
            let detail = store
                .get_unit_detail(&parsed.id)
                .map_err(internal_err)?
                .ok_or_else(|| JsonRpcError {
                    code: -32004,
                    message: format!("Unit \"{}\" not found", parsed.id),
                    data: None,
                })?;
            serde_json::to_value(detail).map_err(internal_err)
        }
        "get_domain_dossier" => {
            let parsed: serde_helpers::DomainParam =
                serde_json::from_value(if params.is_null() { json!({}) } else { params })
                    .map_err(invalid_params)?;
            let dossier = store.dossier(&parsed.domain).map_err(internal_err)?;
            serde_json::to_value(dossier).map_err(internal_err)
        }
        "get_brief" => {
            let parsed: serde_helpers::BriefParam =
                serde_json::from_value(if params.is_null() { json!({}) } else { params })
                    .map_err(invalid_params)?;
            let brief = store
                .brief(
                    parsed.query.as_deref(),
                    parsed.unit_id.as_deref(),
                    parsed.hops,
                )
                .map_err(internal_err)?;
            serde_json::to_value(brief).map_err(internal_err)
        }
        "get_frontier" => {
            let parsed: serde_helpers::FrontierParam =
                serde_json::from_value(if params.is_null() { json!({}) } else { params })
                    .map_err(invalid_params)?;
            let frontier = store.frontier(parsed.limit).map_err(internal_err)?;
            serde_json::to_value(frontier).map_err(internal_err)
        }
        "lookup_source" => {
            let parsed: serde_helpers::SourceParam =
                serde_json::from_value(params).map_err(invalid_params)?;
            let brief = store
                .lookup_source(&parsed.id, parsed.hops)
                .map_err(internal_err)?;
            serde_json::to_value(brief).map_err(internal_err)
        }
        "register_contributor" => {
            let parsed: serde_helpers::RegisterContributorParam =
                serde_json::from_value(params).map_err(invalid_params)?;
            let reg = store
                .register_contributor(
                    &parsed.handle,
                    parsed.author_kind,
                    parsed.affiliation.as_deref(),
                    parsed.orcid.as_deref(),
                )
                .map_err(internal_err)?;
            serde_json::to_value(reg).map_err(internal_err)
        }
        "list_contributors" => {
            let list = store.list_contributors().map_err(internal_err)?;
            serde_json::to_value(list).map_err(internal_err)
        }
        "find_problems" => {
            let problems = store.problem_situations().map_err(internal_err)?;
            Ok(json!({ "count": problems.len(), "problems": problems }))
        }
        "explanatory_stats" => {
            let stats = store.explanatory_stats().map_err(internal_err)?;
            Ok(json!({ "count": stats.len(), "stats": stats }))
        }
        "list_rules" => {
            let rules = store.list_rules();
            serde_json::to_value(rules).map_err(internal_err)
        }
        "list_commits" => {
            let parsed: serde_helpers::LimitParam =
                serde_json::from_value(if params.is_null() { json!({}) } else { params })
                    .map_err(invalid_params)?;
            let commits = store.list_commits(parsed.limit).map_err(internal_err)?;
            serde_json::to_value(commits).map_err(internal_err)
        }
        "verify_integrity" => {
            let report = store.verify_integrity().map_err(internal_err)?;
            serde_json::to_value(report).map_err(internal_err)
        }
        "validate_diff" => {
            let proposal: DiffProposal = serde_json::from_value(params).map_err(invalid_params)?;
            let validation = store.validate_diff(&proposal).map_err(internal_err)?;
            serde_json::to_value(validation).map_err(internal_err)
        }
        "commit_diff" => {
            let proposal: DiffProposal = serde_json::from_value(params).map_err(invalid_params)?;
            let outcome = match contributor_handle {
                Some(h) => store.commit_diff_as(&proposal, Some(h)).map_err(internal_err)?,
                None => store.commit_diff(&proposal).map_err(internal_err)?,
            };
            serde_json::to_value(outcome).map_err(internal_err)
        }
        "export_bundle" => {
            let parsed: serde_helpers::SinceParam =
                serde_json::from_value(if params.is_null() { json!({}) } else { params })
                    .map_err(invalid_params)?;
            let bundle = store
                .export_bundle(parsed.since_commit.as_deref())
                .map_err(internal_err)?;
            serde_json::to_value(bundle).map_err(internal_err)
        }
        "import_bundle" => {
            let bundle: SyncBundle = serde_json::from_value(params).map_err(invalid_params)?;
            let report = store.import_bundle(&bundle).map_err(internal_err)?;
            serde_json::to_value(report).map_err(internal_err)
        }
        _ => Err(JsonRpcError {
            code: -32601,
            message: format!("Method not found: {method}"),
            data: None,
        }),
    }
}

fn invalid_params(e: impl std::fmt::Display) -> JsonRpcError {
    JsonRpcError {
        code: -32602,
        message: format!("Invalid params: {e}"),
        data: None,
    }
}

fn internal_err(e: impl std::fmt::Display) -> JsonRpcError {
    JsonRpcError {
        code: -32000,
        message: format!("Internal error: {e}"),
        data: None,
    }
}

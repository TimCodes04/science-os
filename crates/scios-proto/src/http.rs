use std::collections::{HashMap, VecDeque};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use scios_core::AuthorKind;
use scios_store::{ContributorRecord, ScienceStore};

use crate::mcp::mcp_tools_schema;
use crate::rpc::{dispatch_rpc, dispatch_rpc_as, JsonRpcRequest, JsonRpcResponse};

const MAX_BODY_BYTES: usize = 2 * 1024 * 1024; // 2 MiB for sync bundles
const MAX_ACTIVE_CONNECTIONS: usize = 256;
const SOCKET_IO_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
pub struct HttpServerConfig {
    pub host: String,
    pub port: u16,
    pub api_key: Option<String>,
    pub cors_origin: String,
    pub max_writes_per_minute: usize,
}

impl Default for HttpServerConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".to_string(),
            port: 8080,
            api_key: None,
            cors_origin: "*".to_string(),
            max_writes_per_minute: 30,
        }
    }
}

struct RateLimiter {
    limit_per_min: usize,
    buckets: Mutex<HashMap<IpAddr, VecDeque<Instant>>>,
}

impl RateLimiter {
    fn new(limit_per_min: usize) -> Self {
        Self {
            limit_per_min: limit_per_min.max(1),
            buckets: Mutex::new(HashMap::new()),
        }
    }

    fn check_and_record(&self, ip: IpAddr) -> bool {
        let now = Instant::now();
        let window = Duration::from_secs(60);
        let Ok(mut map) = self.buckets.lock() else {
            return true;
        };
        let queue = map.entry(ip).or_default();
        while let Some(&front) = queue.front() {
            if now.duration_since(front) >= window {
                queue.pop_front();
            } else {
                break;
            }
        }
        if queue.len() >= self.limit_per_min {
            return false;
        }
        queue.push_back(now);
        true
    }
}

struct ConnGuard(Arc<AtomicUsize>);
impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

enum AuthResult {
    Contributor(ContributorRecord),
    Operator,
    Open,
    Unauthorized,
}

struct ServerState {
    store: Mutex<ScienceStore>,
    sse_clients: Mutex<Vec<TcpStream>>,
    api_key: Option<String>,
    cors_origin: String,
    rate_limiter: RateLimiter,
    active_connections: Arc<AtomicUsize>,
}

impl ServerState {
    fn broadcast_event(&self, event: &str, data: &Value) {
        let payload = format!("event: {event}\ndata: {}\n\n", data);
        let mut clients = match self.sse_clients.lock() {
            Ok(c) => c,
            Err(_) => return,
        };
        clients.retain_mut(|stream| {
            stream.write_all(payload.as_bytes()).is_ok() && stream.flush().is_ok()
        });
    }

    fn extract_bearer(auth_header: Option<&str>) -> Option<&str> {
        let header = auth_header?;
        header
            .strip_prefix("Bearer ")
            .or_else(|| header.strip_prefix("bearer "))
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    fn resolve_auth(&self, auth_header: Option<&str>, store: &ScienceStore) -> AuthResult {
        if let Some(token) = Self::extract_bearer(auth_header) {
            if let Ok(Some(record)) = store.authenticate_token(token) {
                return AuthResult::Contributor(record);
            }
            if let Some(expected) = &self.api_key {
                if token == expected.as_str() {
                    return AuthResult::Operator;
                }
            }
            return AuthResult::Unauthorized;
        }

        if self.api_key.is_some() {
            return AuthResult::Unauthorized;
        }
        AuthResult::Open
    }
}

pub fn serve_http(store: ScienceStore, config: HttpServerConfig) -> io::Result<()> {
    let addr = format!("{}:{}", config.host, config.port);
    let listener = TcpListener::bind(&addr)?;
    let local_addr = listener.local_addr()?;
    eprintln!(
        "science-os hosted server listening on http://{} (pq=ml-dsa-65, auth={}, rate={}/min, cors={})",
        local_addr,
        if config.api_key.is_some() {
            "bearer+contributor"
        } else {
            "contributor-or-open"
        },
        config.max_writes_per_minute,
        config.cors_origin
    );

    let active_connections = Arc::new(AtomicUsize::new(0));
    let state = Arc::new(ServerState {
        store: Mutex::new(store),
        sse_clients: Mutex::new(Vec::new()),
        api_key: config.api_key,
        cors_origin: config.cors_origin,
        rate_limiter: RateLimiter::new(config.max_writes_per_minute),
        active_connections: Arc::clone(&active_connections),
    });

    for stream_res in listener.incoming() {
        let Ok(mut stream) = stream_res else {
            continue;
        };
        let prev = active_connections.fetch_add(1, Ordering::AcqRel);
        if prev >= MAX_ACTIVE_CONNECTIONS {
            active_connections.fetch_sub(1, Ordering::AcqRel);
            let _ = send_json_with_cors(
                &mut stream,
                "503 Service Unavailable",
                &state.cors_origin,
                &json!({ "error": "Server connection limit reached" }),
            );
            continue;
        }
        let guard = ConnGuard(Arc::clone(&active_connections));
        let state_ref = Arc::clone(&state);
        thread::spawn(move || {
            let _guard = guard;
            let _ = handle_connection(stream, &state_ref);
        });
    }

    Ok(())
}

fn send_http_response_with_cors(
    stream: &mut TcpStream,
    status_line: &str,
    cors_origin: &str,
    content_type: &str,
    extra_headers: &str,
    body: &[u8],
) -> io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status_line}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Access-Control-Allow-Origin: {cors_origin}\r\n\
         Access-Control-Allow-Methods: GET, POST, OPTIONS\r\n\
         Access-Control-Allow-Headers: Content-Type, Authorization\r\n\
         X-Content-Type-Options: nosniff\r\n\
         X-Frame-Options: DENY\r\n\
         {extra_headers}\
         Connection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

fn send_json_with_cors(
    stream: &mut TcpStream,
    status_line: &str,
    cors_origin: &str,
    value: &Value,
) -> io::Result<()> {
    let bytes = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    send_http_response_with_cors(
        stream,
        status_line,
        cors_origin,
        "application/json; charset=utf-8",
        "",
        &bytes,
    )
}

fn send_rate_limited(stream: &mut TcpStream, cors_origin: &str) -> io::Result<()> {
    let body = serde_json::to_vec(&json!({ "error": "Rate limit exceeded; retry shortly" }))
        .unwrap_or_else(|_| b"{}".to_vec());
    send_http_response_with_cors(
        stream,
        "429 Too Many Requests",
        cors_origin,
        "application/json; charset=utf-8",
        "Retry-After: 60\r\n",
        &body,
    )
}

fn handle_connection(mut stream: TcpStream, state: &ServerState) -> io::Result<()> {
    let _ = stream.set_read_timeout(Some(SOCKET_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(SOCKET_IO_TIMEOUT));
    let peer_ip = stream
        .peer_addr()
        .map(|a| a.ip())
        .unwrap_or_else(|_| IpAddr::from([127, 0, 0, 1]));
    let cors = state.cors_origin.as_str();
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }

    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_path = parts.next().unwrap_or("/");
    let (path, query_str) = raw_path.split_once('?').unwrap_or((raw_path, ""));

    let mut content_length: usize = 0;
    let mut auth_header: Option<String> = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if key == "content-length" {
                content_length = val.parse().unwrap_or(0);
            } else if key == "authorization" {
                auth_header = Some(val.to_string());
            }
        }
    }

    if content_length > MAX_BODY_BYTES {
        return send_json_with_cors(
            &mut stream,
            "413 Payload Too Large",
            cors,
            &json!({ "error": "Request body exceeds 2 MiB limit" }),
        );
    }

    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body)?;
    }

    if method == "OPTIONS" {
        return send_http_response_with_cors(
            &mut stream,
            "204 No Content",
            cors,
            "text/plain",
            "",
            b"",
        );
    }

    if method == "GET" && path == "/health" {
        let store = state.store.lock().map_err(|_| io::Error::other("lock poisoned"))?;
        let status = store.status().map_err(|e| io::Error::other(e.to_string()))?;
        let mut val = serde_json::to_value(status).unwrap_or_else(|_| json!({}));
        if let Some(obj) = val.as_object_mut() {
            obj.insert("multi_user".to_string(), json!(true));
            obj.insert("pq_algorithm".to_string(), json!("ml-dsa-65"));
            obj.insert("auth_required".to_string(), json!(state.api_key.is_some()));
            obj.insert(
                "active_connections".to_string(),
                json!(state.active_connections.load(Ordering::Relaxed)),
            );
        }
        return send_json_with_cors(&mut stream, "200 OK", cors, &val);
    }

    if method == "GET" && path == "/api/auth/me" {
        let store = state.store.lock().map_err(|_| io::Error::other("lock poisoned"))?;
        return match ServerState::extract_bearer(auth_header.as_deref()) {
            Some(tok) => match store.authenticate_token(tok) {
                Ok(Some(record)) => {
                    let val = serde_json::to_value(record).unwrap_or_else(|_| json!({}));
                    send_json_with_cors(&mut stream, "200 OK", cors, &val)
                }
                _ => send_json_with_cors(
                    &mut stream,
                    "401 Unauthorized",
                    cors,
                    &json!({ "error": "Invalid bearer token" }),
                ),
            },
            None => send_json_with_cors(
                &mut stream,
                "401 Unauthorized",
                cors,
                &json!({ "error": "Missing Authorization bearer token" }),
            ),
        };
    }

    if method == "POST" && path == "/api/auth/register" {
        if !state.rate_limiter.check_and_record(peer_ip) {
            return send_rate_limited(&mut stream, cors);
        }
        let parsed: Value = match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(e) => {
                return send_json_with_cors(
                    &mut stream,
                    "400 Bad Request",
                    cors,
                    &json!({ "error": format!("Invalid JSON: {e}") }),
                );
            }
        };
        let handle = parsed.get("handle").and_then(|v| v.as_str()).unwrap_or("");
        let author_kind: AuthorKind = parsed
            .get("author_kind")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or(AuthorKind::Human);
        let affiliation = parsed.get("affiliation").and_then(|v| v.as_str());
        let orcid = parsed.get("orcid").and_then(|v| v.as_str());
        let store = state.store.lock().map_err(|_| io::Error::other("lock poisoned"))?;
        return match store.register_contributor(handle, author_kind, affiliation, orcid) {
            Ok(reg) => {
                let val = serde_json::to_value(reg).unwrap_or_else(|_| json!({}));
                send_json_with_cors(&mut stream, "201 Created", cors, &val)
            }
            Err(e) => send_json_with_cors(
                &mut stream,
                "400 Bad Request",
                cors,
                &json!({ "error": e.to_string() }),
            ),
        };
    }

    if method == "GET" && path.starts_with("/api/dossier/") {
        let domain = path.trim_start_matches("/api/dossier/");
        let store = state.store.lock().map_err(|_| io::Error::other("lock poisoned"))?;
        let dossier = store
            .dossier(domain)
            .map_err(|e| io::Error::other(e.to_string()))?;
        let val = serde_json::to_value(dossier).unwrap_or_else(|_| json!({}));
        return send_json_with_cors(&mut stream, "200 OK", cors, &val);
    }

    if method == "GET" && path == "/api/frontier" {
        let limit = parse_query_param(query_str, "limit")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(12);
        let store = state.store.lock().map_err(|_| io::Error::other("lock poisoned"))?;
        let frontier = store
            .frontier(limit)
            .map_err(|e| io::Error::other(e.to_string()))?;
        let val = serde_json::to_value(frontier).unwrap_or_else(|_| json!({}));
        return send_json_with_cors(&mut stream, "200 OK", cors, &val);
    }

    if method == "GET" && path == "/api/brief" {
        let query = parse_query_param(query_str, "q")
            .or_else(|| parse_query_param(query_str, "query"));
        let unit_id = parse_query_param(query_str, "unit_id");
        let hops = parse_query_param(query_str, "hops")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(1);
        let store = state.store.lock().map_err(|_| io::Error::other("lock poisoned"))?;
        let brief = store
            .brief(query.as_deref(), unit_id.as_deref(), hops)
            .map_err(|e| io::Error::other(e.to_string()))?;
        let val = serde_json::to_value(brief).unwrap_or_else(|_| json!({}));
        return send_json_with_cors(&mut stream, "200 OK", cors, &val);
    }

    if method == "GET" && path == "/api/source" {
        let raw_id = parse_query_param(query_str, "id").unwrap_or_default();
        let hops = parse_query_param(query_str, "hops")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(1);
        let store = state.store.lock().map_err(|_| io::Error::other("lock poisoned"))?;
        let brief = store
            .lookup_source(&raw_id, hops)
            .map_err(|e| io::Error::other(e.to_string()))?;
        let val = serde_json::to_value(brief).unwrap_or_else(|_| json!({}));
        return send_json_with_cors(&mut stream, "200 OK", cors, &val);
    }

    if method == "GET" && path == "/events" {
        let _ = stream.set_read_timeout(None);
        let _ = stream.set_write_timeout(None);
        let sse_head = format!(
            "HTTP/1.1 200 OK\r\n\
             Content-Type: text/event-stream\r\n\
             Cache-Control: no-cache\r\n\
             Access-Control-Allow-Origin: {cors}\r\n\
             X-Content-Type-Options: nosniff\r\n\
             Connection: keep-alive\r\n\r\n\
             event: connected\ndata: {{\"ok\":true}}\n\n"
        );
        stream.write_all(sse_head.as_bytes())?;
        stream.flush()?;
        if let Ok(mut clients) = state.sse_clients.lock() {
            clients.push(stream);
        }
        return Ok(());
    }

    if method == "POST" && path == "/sync/pull" {
        let params: Value = if body.is_empty() {
            json!({})
        } else {
            serde_json::from_slice(&body).unwrap_or_else(|_| json!({}))
        };
        let mut store = state.store.lock().map_err(|_| io::Error::other("lock poisoned"))?;
        return match dispatch_rpc(&mut store, "export_bundle", params) {
            Ok(val) => send_json_with_cors(&mut stream, "200 OK", cors, &val),
            Err(e) => {
                send_json_with_cors(&mut stream, "400 Bad Request", cors, &json!({ "error": e.message }))
            }
        };
    }

    if method == "POST" && path == "/sync/push" {
        if !state.rate_limiter.check_and_record(peer_ip) {
            return send_rate_limited(&mut stream, cors);
        }
        let mut store = state.store.lock().map_err(|_| io::Error::other("lock poisoned"))?;
        if matches!(state.resolve_auth(auth_header.as_deref(), &store), AuthResult::Unauthorized) {
            return send_json_with_cors(
                &mut stream,
                "401 Unauthorized",
                cors,
                &json!({ "error": "Unauthorized: valid Bearer token required" }),
            );
        }
        let params: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
        return match dispatch_rpc(&mut store, "import_bundle", params) {
            Ok(val) => {
                state.broadcast_event("sync_imported", &val);
                send_json_with_cors(&mut stream, "200 OK", cors, &val)
            }
            Err(e) => {
                send_json_with_cors(&mut stream, "400 Bad Request", cors, &json!({ "error": e.message }))
            }
        };
    }

    if method == "POST" && path == "/rpc" {
        let req: JsonRpcRequest = match serde_json::from_slice(&body) {
            Ok(r) => r,
            Err(e) => {
                let resp =
                    JsonRpcResponse::err(Value::Null, -32700, format!("Parse error: {e}"), None);
                return send_json_with_cors(
                    &mut stream,
                    "400 Bad Request",
                    cors,
                    &serde_json::to_value(resp).unwrap(),
                );
            }
        };

        let id = req.id.unwrap_or(Value::Null);
        let is_mutating = matches!(
            req.method.as_str(),
            "commit_diff" | "submit_diff" | "import_bundle"
        );
        if is_mutating && !state.rate_limiter.check_and_record(peer_ip) {
            return send_rate_limited(&mut stream, cors);
        }

        let rpc_method = if req.method == "submit_diff" {
            "commit_diff"
        } else {
            req.method.as_str()
        };
        let params = req.params.unwrap_or(Value::Null);

        let result = {
            let mut store = state.store.lock().map_err(|_| io::Error::other("lock poisoned"))?;
            let contributor_handle = if is_mutating {
                match state.resolve_auth(auth_header.as_deref(), &store) {
                    AuthResult::Contributor(rec) => Some(rec.handle),
                    AuthResult::Operator | AuthResult::Open => None,
                    AuthResult::Unauthorized => {
                        let resp = JsonRpcResponse::err(
                            id,
                            -32001,
                            "Unauthorized: valid Bearer token required",
                            None,
                        );
                        return send_json_with_cors(
                            &mut stream,
                            "401 Unauthorized",
                            cors,
                            &serde_json::to_value(resp).unwrap(),
                        );
                    }
                }
            } else {
                None
            };
            dispatch_rpc_as(&mut store, rpc_method, params, contributor_handle.as_deref())
        };

        match result {
            Ok(val) => {
                if is_mutating && val.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                    if let Some(commit) = val.get("commit") {
                        state.broadcast_event("diff_committed", commit);
                    }
                }
                let resp = JsonRpcResponse::ok(id, val);
                return send_json_with_cors(
                    &mut stream,
                    "200 OK",
                    cors,
                    &serde_json::to_value(resp).unwrap(),
                );
            }
            Err(e) => {
                let resp = JsonRpcResponse::err(id, e.code, e.message, e.data);
                return send_json_with_cors(
                    &mut stream,
                    "200 OK",
                    cors,
                    &serde_json::to_value(resp).unwrap(),
                );
            }
        }
    }

    if method == "POST" && path == "/mcp" {
        let req: JsonRpcRequest = match serde_json::from_slice(&body) {
            Ok(r) => r,
            Err(e) => {
                let resp =
                    JsonRpcResponse::err(Value::Null, -32700, format!("Parse error: {e}"), None);
                return send_json_with_cors(
                    &mut stream,
                    "400 Bad Request",
                    cors,
                    &serde_json::to_value(resp).unwrap(),
                );
            }
        };

        let Some(id) = req.id.clone() else {
            return send_http_response_with_cors(
                &mut stream,
                "202 Accepted",
                cors,
                "text/plain",
                "",
                b"",
            );
        };

        let resp = match req.method.as_str() {
            "initialize" => JsonRpcResponse::ok(
                id,
                json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": { "name": "science-os-hosted", "version": env!("CARGO_PKG_VERSION") }
                }),
            ),
            "ping" => JsonRpcResponse::ok(id, json!({})),
            "tools/list" => JsonRpcResponse::ok(id, json!({ "tools": mcp_tools_schema() })),
            "tools/call" => {
                let params = req.params.unwrap_or_else(|| json!({}));
                let tool_name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let arguments = params.get("arguments").cloned().unwrap_or_else(|| json!({}));

                let is_mutating = matches!(
                    tool_name,
                    "submit_diff" | "commit_diff" | "import_bundle" | "register_contributor"
                );
                if is_mutating && !state.rate_limiter.check_and_record(peer_ip) {
                    return send_rate_limited(&mut stream, cors);
                }

                let rpc_method = if tool_name == "submit_diff" {
                    "commit_diff"
                } else {
                    tool_name
                };

                let rpc_res = {
                    let mut store = state.store.lock().map_err(|_| io::Error::other("lock poisoned"))?;
                    let contributor_handle = if is_mutating && tool_name != "register_contributor" {
                        match state.resolve_auth(auth_header.as_deref(), &store) {
                            AuthResult::Contributor(rec) => Some(rec.handle),
                            AuthResult::Operator | AuthResult::Open => None,
                            AuthResult::Unauthorized => {
                                let err_resp = JsonRpcResponse::err(
                                    id,
                                    -32001,
                                    "Unauthorized: valid Bearer token required",
                                    None,
                                );
                                return send_json_with_cors(
                                    &mut stream,
                                    "401 Unauthorized",
                                    cors,
                                    &serde_json::to_value(err_resp).unwrap(),
                                );
                            }
                        }
                    } else {
                        None
                    };
                    dispatch_rpc_as(
                        &mut store,
                        rpc_method,
                        arguments,
                        contributor_handle.as_deref(),
                    )
                };

                match rpc_res {
                    Ok(val) => {
                        if is_mutating && val.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                            if let Some(commit) = val.get("commit") {
                                state.broadcast_event("diff_committed", commit);
                            }
                        }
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
                    Err(e) => JsonRpcResponse::ok(
                        id,
                        json!({
                            "isError": true,
                            "content": [{ "type": "text", "text": e.message }]
                        }),
                    ),
                }
            }
            other => JsonRpcResponse::err(id, -32601, format!("Method not found: {other}"), None),
        };

        return send_json_with_cors(
            &mut stream,
            "200 OK",
            cors,
            &serde_json::to_value(resp).unwrap(),
        );
    }

    send_json_with_cors(
        &mut stream,
        "404 Not Found",
        cors,
        &json!({ "error": "Not found" }),
    )
}

fn parse_query_param(query_str: &str, target: &str) -> Option<String> {
    for pair in query_str.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == target {
                return Some(decode_percent_component(v));
            }
        }
    }
    None
}

fn decode_percent_component(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                    if let Ok(val) = u8::from_str_radix(hex, 16) {
                        out.push(val);
                        i += 3;
                        continue;
                    }
                }
                out.push(b'%');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use scios_core::{AuthorKind, DiffOp, DiffProposal, SourceRef, UnitKind, UnitStatus};
    use tempfile::TempDir;

    fn http_request(
        addr: std::net::SocketAddr,
        method: &str,
        path: &str,
        auth: Option<&str>,
        body: Option<&str>,
    ) -> (String, String) {
        let mut stream = TcpStream::connect(addr).unwrap();
        let body_bytes = body.unwrap_or("").as_bytes();
        let auth_line = auth
            .map(|t| format!("Authorization: Bearer {t}\r\n"))
            .unwrap_or_default();
        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{auth_line}Connection: close\r\n\r\n",
            body_bytes.len()
        );
        stream.write_all(req.as_bytes()).unwrap();
        stream.write_all(body_bytes).unwrap();
        stream.flush().unwrap();

        let mut raw = String::new();
        stream.read_to_string(&mut raw).unwrap();
        let (head, resp_body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
        let status = head.lines().next().unwrap_or("").to_string();
        (status, resp_body.to_string())
    }

    #[test]
    fn hosted_http_mcp_dossier_sync_and_pq_auth_work() {
        let dir = TempDir::new().unwrap();
        let mut store = ScienceStore::init(dir.path()).unwrap();
        store
            .commit_diff(&DiffProposal {
                author: "physics-lab".to_string(),
                author_kind: AuthorKind::Human,
                message: "Seed quantum finding".to_string(),
                operations: vec![DiffOp::AddUnit {
                    id: Some("fnd_q1".to_string()),
                    kind: UnitKind::Finding,
                    title: "C60 interference decay".to_string(),
                    body: "Matches decoherence rate.".to_string(),
                    status: Some(UnitStatus::Active),
                    domain: "quantum-foundations".to_string(),
                    tags: BTreeSet::new(),
                    scope: None,
                    assumptions: vec![],
                    forbids: vec![],
                    criticism_severity: None,
                    measurements: vec![],
                    artifacts: vec![],
                    sources: vec![SourceRef {
                        scheme: "doi".to_string(),
                        id: "10.1038/44348".to_string(),
                        title: Some("Wave-particle duality of C60 molecules".to_string()),
                        url: Some("https://doi.org/10.1038/44348".to_string()),
                    }],
                    metadata: BTreeMap::new(),
                }],
            })
            .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(ServerState {
            store: Mutex::new(store),
            sse_clients: Mutex::new(Vec::new()),
            api_key: Some("secret-token".to_string()),
            cors_origin: "*".to_string(),
            rate_limiter: RateLimiter::new(4),
            active_connections: Arc::new(AtomicUsize::new(0)),
        });

        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let st = Arc::clone(&state);
                thread::spawn(move || {
                    let _ = handle_connection(stream, &st);
                });
            }
        });

        let (st1, b1) = http_request(addr, "GET", "/health", None, None);
        assert!(st1.contains("200 OK"), "status={st1}");
        let v1: Value = serde_json::from_str(&b1).unwrap();
        assert_eq!(v1["pq_algorithm"], "ml-dsa-65");

        let (st2, b2) = http_request(addr, "GET", "/api/dossier/quantum-foundations", None, None);
        assert!(st2.contains("200 OK"));
        let v2: Value = serde_json::from_str(&b2).unwrap();
        assert_eq!(v2["findings"].as_array().unwrap().len(), 1);

        let mcp_list = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#;
        let (st3, b3) = http_request(addr, "POST", "/mcp", None, Some(mcp_list));
        assert!(st3.contains("200 OK"));
        let v3: Value = serde_json::from_str(&b3).unwrap();
        assert_eq!(v3["result"]["tools"].as_array().unwrap().len(), 16);

        let (st_src, b_src) = http_request(addr, "GET", "/api/source?id=10.1038%2F44348", None, None);
        assert!(st_src.contains("200 OK"));
        let v_src: Value = serde_json::from_str(&b_src).unwrap();
        assert_eq!(v_src["findings"].as_array().unwrap().len(), 1);

        let (st_front, b_front) = http_request(addr, "GET", "/api/frontier", None, None);
        assert!(st_front.contains("200 OK"));
        let v_front: Value = serde_json::from_str(&b_front).unwrap();
        assert_eq!(v_front["counts"]["total_units"], 1);

        let (st_brief, b_brief) = http_request(addr, "GET", "/api/brief?q=C60%20decay", None, None);
        assert!(st_brief.contains("200 OK"));
        let v_brief: Value = serde_json::from_str(&b_brief).unwrap();
        assert_eq!(v_brief["findings"].as_array().unwrap().len(), 1);

        let (st4, b4) = http_request(addr, "POST", "/sync/pull", None, Some("{}"));
        assert!(st4.contains("200 OK"));
        let v4: Value = serde_json::from_str(&b4).unwrap();
        assert_eq!(v4["commits"].as_array().unwrap().len(), 1);

        let unauth_commit = r#"{"jsonrpc":"2.0","id":3,"method":"commit_diff","params":{"author":"u","message":"m","operations":[]}}"#;
        let (st5, _) = http_request(addr, "POST", "/rpc", None, Some(unauth_commit));
        assert!(st5.contains("401 Unauthorized"), "status={st5}");

        // Register a contributor and commit using their personal bearer token (spoofed author overridden)
        let reg_body = r#"{"handle":"dirac-lab","author_kind":"human","affiliation":"Cambridge"}"#;
        let (st_reg, b_reg) = http_request(addr, "POST", "/api/auth/register", None, Some(reg_body));
        assert!(st_reg.contains("201 Created"), "status={st_reg} body={b_reg}");
        let v_reg: Value = serde_json::from_str(&b_reg).unwrap();
        let token = v_reg["api_token"].as_str().unwrap();
        let key_id = v_reg["contributor"]["key_id"].as_str().unwrap();

        let (st_me, b_me) = http_request(addr, "GET", "/api/auth/me", Some(token), None);
        assert!(st_me.contains("200 OK"), "status={st_me}");
        let v_me: Value = serde_json::from_str(&b_me).unwrap();
        assert_eq!(v_me["handle"], "dirac-lab");

        let commit_body = r#"{"jsonrpc":"2.0","id":4,"method":"commit_diff","params":{"author":"spoof","author_kind":"agent","message":"Dirac test","operations":[{"op":"add_unit","id":"prob_dirac","kind":"problem","title":"Dirac open problem","body":"Test body","domain":"quantum-foundations"}]}}"#;
        let (st_c, b_c) = http_request(addr, "POST", "/rpc", Some(token), Some(commit_body));
        assert!(st_c.contains("200 OK"), "status={st_c}");
        let v_c: Value = serde_json::from_str(&b_c).unwrap();
        assert_eq!(v_c["result"]["ok"], true);
        assert_eq!(v_c["result"]["commit"]["author"], "dirac-lab");
        assert_eq!(v_c["result"]["commit"]["author_kind"], "human");
        assert_eq!(v_c["result"]["commit"]["signature"]["key_id"], key_id);

        // Rate limiter trips on >4 writes per minute (already used 3: unauth rpc, register, commit)
        let _ = http_request(addr, "POST", "/rpc", Some("bad"), Some(unauth_commit));
        let (st_rl, _) = http_request(addr, "POST", "/rpc", Some("bad"), Some(unauth_commit));
        assert!(st_rl.contains("429 Too Many Requests"), "status={st_rl}");
    }
}

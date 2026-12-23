//! HTTP server: JSON-RPC, MCP, sync, live events and the web app, on one origin.
//!
//! Anyone who can reach the port can read. Publishing needs a commit signed by a
//! registered key, so the server holds nobody's private key. Put a TLS proxy in
//! front of it when it is reachable from outside.

use std::collections::{HashMap, VecDeque};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{json, Map, Value};

use scios_core::{is_blake3_hex, is_safe_relative_path, secrets_match};
use scios_store::ScienceStore;

use crate::local::{handle_mcp, Request as RpcRequest, Response as RpcResponse};
use crate::methods::{dispatch, is_costly, Caller, RpcError};

const MAX_HEAD: u64 = 32 * 1024;
const MAX_BODY: usize = 8 * 1024 * 1024;
/// Bundles carry files as hex, so they need more room. Operator only.
const MAX_BUNDLE: usize = 160 * 1024 * 1024;
const MAX_CONNECTIONS: usize = 256;
const MAX_EVENT_CLIENTS: usize = 100;
const IO_TIMEOUT: Duration = Duration::from_secs(10);
const HEAD_DEADLINE: Duration = Duration::from_secs(20);
const BODY_DEADLINE: Duration = Duration::from_secs(120);

#[derive(Debug, Clone)]
pub struct HttpServerConfig {
    pub host: String,
    pub port: u16,
    /// Bearer token allowed to import bundles and register members.
    pub operator_key: Option<String>,
    /// Let anyone register a key and publish.
    pub open_registration: bool,
    /// Other web origins that may call this server.
    pub cors_origin: Option<String>,
    /// Extra host name this server answers to, when behind a proxy.
    pub public_host: Option<String>,
    /// Folder with the built web app.
    pub web_dir: Option<PathBuf>,
    pub max_writes_per_minute: usize,
}

impl Default for HttpServerConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".to_string(),
            port: 8080,
            operator_key: None,
            open_registration: false,
            cors_origin: None,
            public_host: None,
            web_dir: None,
            max_writes_per_minute: 60,
        }
    }
}

struct RateLimiter {
    limit: usize,
    seen: Mutex<HashMap<IpAddr, VecDeque<Instant>>>,
}

impl RateLimiter {
    fn allow(&self, ip: IpAddr) -> bool {
        const WINDOW: Duration = Duration::from_secs(60);
        let now = Instant::now();
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        if seen.len() > 10_000 {
            seen.retain(|_, q| q.back().is_some_and(|t| now.duration_since(*t) < WINDOW));
        }
        let queue = seen.entry(ip).or_default();
        while queue.front().is_some_and(|t| now.duration_since(*t) >= WINDOW) {
            queue.pop_front();
        }
        let allowed = queue.len() < self.limit;
        if allowed {
            queue.push_back(now);
        }
        allowed
    }
}

enum Broadcast {
    Join(TcpStream),
    Event(String),
}

/// One thread owns every event stream, so a stuck reader can't hold up commits.
fn run_broadcaster(rx: Receiver<Broadcast>) {
    let mut clients: Vec<TcpStream> = Vec::new();
    loop {
        let text = match rx.recv_timeout(Duration::from_secs(20)) {
            Ok(Broadcast::Join(stream)) => {
                if clients.len() < MAX_EVENT_CLIENTS {
                    clients.push(stream);
                }
                continue;
            }
            Ok(Broadcast::Event(text)) => text,
            Err(RecvTimeoutError::Timeout) => ": keep-alive\n\n".to_string(),
            Err(RecvTimeoutError::Disconnected) => return,
        };
        clients.retain_mut(|c| c.write_all(text.as_bytes()).is_ok());
    }
}

struct State {
    config: HttpServerConfig,
    store: Mutex<ScienceStore>,
    limiter: RateLimiter,
    events: Mutex<Sender<Broadcast>>,
    connections: AtomicUsize,
}

impl State {
    fn store(&self) -> MutexGuard<'_, ScienceStore> {
        // A panic mid-request rolls its transaction back, so the store is fine.
        self.store.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn send(&self, message: Broadcast) {
        let _ = self.events.lock().unwrap_or_else(PoisonError::into_inner).send(message);
    }
}

pub struct Server {
    listener: TcpListener,
    state: Arc<State>,
}

impl Server {
    pub fn bind(store: ScienceStore, config: HttpServerConfig) -> io::Result<Self> {
        let listener = TcpListener::bind((config.host.as_str(), config.port))?;
        let (tx, rx) = channel();
        thread::spawn(move || run_broadcaster(rx));
        let state = State {
            limiter: RateLimiter { limit: config.max_writes_per_minute.max(1), seen: Mutex::default() },
            store: Mutex::new(store),
            events: Mutex::new(tx),
            connections: AtomicUsize::new(0),
            config,
        };
        Ok(Self { listener, state: Arc::new(state) })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    pub fn run(self) -> io::Result<()> {
        for stream in self.listener.incoming() {
            let Ok(stream) = stream else { continue };
            let state = Arc::clone(&self.state);
            if state.connections.fetch_add(1, Ordering::AcqRel) >= MAX_CONNECTIONS {
                state.connections.fetch_sub(1, Ordering::AcqRel);
                continue;
            }
            thread::spawn(move || {
                struct Guard(Arc<State>);
                impl Drop for Guard {
                    fn drop(&mut self) {
                        self.0.connections.fetch_sub(1, Ordering::AcqRel);
                    }
                }
                let guard = Guard(state);
                let _ = handle(stream, &guard.0);
            });
        }
        Ok(())
    }
}

pub fn serve_http(store: ScienceStore, config: HttpServerConfig) -> io::Result<()> {
    let registration = match (config.open_registration, config.operator_key.is_some()) {
        (true, _) => "open to anyone",
        (false, true) => "operator only",
        (false, false) => "closed",
    };
    let web = config.web_dir.is_some();
    let server = Server::bind(store, config)?;
    eprintln!("science-os listening on http://{}", server.local_addr()?);
    eprintln!("  reading: open to anyone who can reach this port");
    eprintln!("  registration: {registration}");
    if !web {
        eprintln!("  web app: off (pass --web <folder>)");
    }
    server.run()
}

struct Request {
    method: String,
    path: String,
    query: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

struct Reply {
    status: &'static str,
    content_type: &'static str,
    extra: String,
    body: Vec<u8>,
}

impl Reply {
    fn json(status: &'static str, value: &impl Serialize) -> Self {
        Self {
            status,
            content_type: "application/json; charset=utf-8",
            extra: "Cache-Control: no-store\r\n".to_string(),
            body: serde_json::to_vec(value).unwrap_or_default(),
        }
    }

    fn error(status: &'static str, message: &str) -> Self {
        Self::json(status, &json!({ "error": message }))
    }

    fn from_rpc(result: Result<Value, RpcError>) -> Self {
        match result {
            Ok(value) => Self::json("200 OK", &value),
            Err(e) => {
                let status = match e.code {
                    -32001 => "403 Forbidden",
                    -32004 | -32601 => "404 Not Found",
                    -32602 => "400 Bad Request",
                    -32029 => "429 Too Many Requests",
                    _ => "500 Internal Server Error",
                };
                Self::error(status, &e.message)
            }
        }
    }

    fn write(self, stream: &mut TcpStream, state: &State, head_only: bool) -> io::Result<()> {
        let cors = match &state.config.cors_origin {
            Some(origin) => format!(
                "Access-Control-Allow-Origin: {origin}\r\nAccess-Control-Allow-Methods: GET, POST\r\n\
                 Access-Control-Allow-Headers: Content-Type, Authorization\r\nVary: Origin\r\n"
            ),
            None => String::new(),
        };
        let head = format!(
            "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n{cors}{}\
             X-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n",
            self.status,
            self.content_type,
            self.body.len(),
            self.extra
        );
        stream.write_all(head.as_bytes())?;
        if !head_only {
            stream.write_all(&self.body)?;
        }
        stream.flush()
    }
}

fn read_request(stream: &TcpStream, state: &State) -> io::Result<Result<Request, Reply>> {
    let start = Instant::now();
    let mut reader = BufReader::new(stream);
    let mut head = Vec::new();
    loop {
        let before = head.len();
        reader.by_ref().take(MAX_HEAD - before as u64).read_until(b'\n', &mut head)?;
        let line = &head[before..];
        if line == b"\r\n" || line == b"\n" {
            break;
        }
        if line.is_empty() || head.len() as u64 >= MAX_HEAD || start.elapsed() > HEAD_DEADLINE {
            return Ok(Err(Reply::error("400 Bad Request", "incomplete or oversized request head")));
        }
    }
    let head = String::from_utf8_lossy(&head);
    let mut lines = head.lines();
    let mut parts = lines.next().unwrap_or("").split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let headers: HashMap<String, String> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    let mut request = Request {
        method,
        path: decode(path, false),
        query: query.to_string(),
        headers,
        body: Vec::new(),
    };
    if request.headers.contains_key("transfer-encoding") {
        return Ok(Err(Reply::error("411 Length Required", "send a Content-Length")));
    }
    let length = match request.headers.get("content-length").map(|v| v.parse::<usize>()) {
        None => 0,
        Some(Ok(n)) => n,
        Some(Err(_)) => return Ok(Err(Reply::error("400 Bad Request", "bad Content-Length"))),
    };
    let limit = if is_operator(&request, state) { MAX_BUNDLE } else { MAX_BODY };
    if length > limit {
        return Ok(Err(Reply::error("413 Payload Too Large", &format!("the limit is {} MB", limit / 1024 / 1024))));
    }
    let start = Instant::now();
    let mut chunk = [0u8; 64 * 1024];
    while request.body.len() < length {
        let want = chunk.len().min(length - request.body.len());
        let n = reader.read(&mut chunk[..want])?;
        if n == 0 || start.elapsed() > BODY_DEADLINE {
            return Ok(Err(Reply::error("408 Request Timeout", "the request body didn't arrive")));
        }
        request.body.extend_from_slice(&chunk[..n]);
    }
    Ok(Ok(request))
}

fn is_operator(request: &Request, state: &State) -> bool {
    let token = request
        .headers
        .get("authorization")
        .and_then(|h| h.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, token)| token.trim());
    match (&state.config.operator_key, token) {
        (Some(expected), Some(token)) => secrets_match(expected, token),
        _ => false,
    }
}

/// A server on this machine only answers to local names. Otherwise a website
/// could point its own domain at 127.0.0.1 and talk to it from the browser.
fn host_allowed(request: &Request, state: &State) -> bool {
    let bind = state.config.host.as_str();
    let loopback = bind == "localhost" || bind.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    if !loopback {
        return true;
    }
    let host = request.headers.get("host").map(String::as_str).unwrap_or("");
    let name = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => host.split(':').next().unwrap_or(""),
    };
    matches!(name, "localhost" | "127.0.0.1" | "::1") || state.config.public_host.as_deref().is_some_and(|h| h == name || h == host)
}

fn handle(mut stream: TcpStream, state: &State) -> io::Result<()> {
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    let peer = stream.peer_addr()?.ip();
    let request = match read_request(&stream, state)? {
        Ok(request) => request,
        Err(reply) => return reply.write(&mut stream, state, false),
    };
    if !host_allowed(&request, state) {
        return Reply::error("421 Misdirected Request", "unknown host name").write(&mut stream, state, false);
    }
    if request.method == "GET" && request.path == "/events" {
        return join_events(stream, state);
    }
    let head_only = request.method == "HEAD";
    route(&request, peer, state).write(&mut stream, state, head_only)
}

fn join_events(mut stream: TcpStream, state: &State) -> io::Result<()> {
    let cors = state
        .config
        .cors_origin
        .as_ref()
        .map(|o| format!("Access-Control-Allow-Origin: {o}\r\n"))
        .unwrap_or_default();
    stream.write_all(
        format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n{cors}Connection: close\r\n\r\nevent: connected\ndata: {{}}\n\n")
            .as_bytes(),
    )?;
    stream.set_write_timeout(Some(Duration::from_secs(1)))?;
    state.send(Broadcast::Join(stream));
    Ok(())
}

fn route(request: &Request, peer: IpAddr, state: &State) -> Reply {
    let caller = if is_operator(request, state) {
        Caller::Operator
    } else {
        Caller::Remote { registration_open: state.config.open_registration }
    };
    let call = |method: &str, params: Value| -> Result<Value, RpcError> {
        if is_costly(method) && caller != Caller::Operator && !state.limiter.allow(peer) {
            return Err(RpcError::new(-32029, "too many requests. Try again in a minute"));
        }
        let result = dispatch(&mut state.store(), caller, method, params)?;
        announce(method, &result, state);
        Ok(result)
    };

    match (request.method.as_str(), request.path.as_str()) {
        ("OPTIONS", _) => Reply { status: "204 No Content", content_type: "text/plain", extra: String::new(), body: Vec::new() },
        ("GET" | "HEAD", "/health") => Reply::from_rpc(call("health", Value::Null)),
        ("GET" | "HEAD", path) => {
            if let Some(method) = path.strip_prefix("/api/") {
                if is_costly(method) {
                    return Reply::error("405 Method Not Allowed", "use POST /rpc");
                }
                Reply::from_rpc(call(method, query_params(&request.query)))
            } else if let Some(hash) = path.strip_prefix("/blob/") {
                blob(hash, state)
            } else {
                static_file(path, state)
            }
        }
        ("POST", path) => {
            // Browsers can't send this type to another site without asking first,
            // which is what stops a hostile page from posting here.
            let is_json = request
                .headers
                .get("content-type")
                .is_some_and(|t| t.split(';').next().unwrap_or("").trim().eq_ignore_ascii_case("application/json"));
            if !is_json {
                return Reply::error("415 Unsupported Media Type", "send application/json");
            }
            match path {
                "/rpc" => match serde_json::from_slice::<RpcRequest>(&request.body) {
                    Err(e) => Reply::json("400 Bad Request", &RpcResponse::parse_error(&e)),
                    Ok(r) => Reply::json("200 OK", &RpcResponse::new(r.id.unwrap_or(Value::Null), call(&r.method, r.params))),
                },
                "/mcp" => match serde_json::from_slice::<RpcRequest>(&request.body) {
                    Err(e) => Reply::json("400 Bad Request", &RpcResponse::parse_error(&e)),
                    Ok(r) => match handle_mcp(r, false, call) {
                        Some(response) => Reply::json("200 OK", &response),
                        None => Reply { status: "202 Accepted", content_type: "text/plain", extra: String::new(), body: Vec::new() },
                    },
                },
                "/sync/pull" | "/sync/push" => {
                    let method = if path == "/sync/pull" { "export_bundle" } else { "import_bundle" };
                    match serde_json::from_slice(&request.body) {
                        Err(e) => Reply::error("400 Bad Request", &e.to_string()),
                        Ok(params) => Reply::from_rpc(call(method, params)),
                    }
                }
                _ => Reply::error("404 Not Found", "not found"),
            }
        }
        _ => Reply::error("405 Method Not Allowed", "use GET or POST"),
    }
}

fn announce(method: &str, result: &Value, state: &State) {
    if result.get("ok") != Some(&json!(true)) {
        return;
    }
    let (event, data) = match method {
        "submit_commit" => {
            let c = &result["commit"];
            ("commit", json!({ "id": c["id"], "author": c["author"], "message": c["message"] }))
        }
        "import_bundle" => ("import", json!({ "commits": result["imported_commits"] })),
        _ => return,
    };
    state.send(Broadcast::Event(format!("event: {event}\ndata: {data}\n\n")));
}

/// Files are other people's data: always a download, never a page.
fn blob(hash: &str, state: &State) -> Reply {
    if !is_blake3_hex(hash) {
        return Reply::error("400 Bad Request", "not a BLAKE3 digest");
    }
    match state.store().get_blob(hash) {
        Ok(Some(body)) => Reply {
            status: "200 OK",
            content_type: "application/octet-stream",
            extra: format!("Content-Disposition: attachment; filename=\"{hash}\"\r\nCache-Control: public, max-age=31536000, immutable\r\n"),
            body,
        },
        Ok(None) => Reply::error("404 Not Found", "this node doesn't hold that file"),
        Err(e) => Reply::error("500 Internal Server Error", &e.to_string()),
    }
}

fn static_file(path: &str, state: &State) -> Reply {
    let Some(root) = &state.config.web_dir else {
        return Reply::error("404 Not Found", "not found");
    };
    let relative = path.trim_start_matches('/');
    let file = is_safe_relative_path(relative).then(|| root.join(relative)).filter(|f| f.is_file());
    // Unknown paths are routes inside the app, such as /doi/10.1038/44348.
    let (file, is_page) = match file {
        Some(f) => (f, relative == "index.html"),
        None if relative.starts_with("assets/") => return Reply::error("404 Not Found", "not found"),
        None => (root.join("index.html"), true),
    };
    let Ok(body) = std::fs::read(&file) else {
        return Reply::error("404 Not Found", "the web app isn't built");
    };
    let extra = if is_page {
        // Signing keys live in the browser, so no script from anywhere else.
        "Cache-Control: no-cache\r\nContent-Security-Policy: default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\n"
    } else {
        "Cache-Control: public, max-age=3600\r\n"
    };
    Reply { status: "200 OK", content_type: mime(&file), extra: extra.to_string(), body }
}

fn mime(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "json" => "application/json",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

/// `?limit=5&search=x` as method parameters.
fn query_params(query: &str) -> Value {
    let pairs = query.split('&').filter_map(|p| p.split_once('=')).map(|(k, v)| {
        let value = decode(v, true);
        let is_count = matches!(k, "limit" | "offset" | "hops");
        let value = match value.parse::<u64>() {
            Ok(n) if is_count => json!(n),
            _ => json!(value),
        };
        (k.to_string(), value)
    });
    Value::Object(pairs.collect::<Map<_, _>>())
}

fn decode(raw: &str, plus_is_space: bool) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(b)) => {
                out.push(b);
                i += 3;
                continue;
            }
            (b'+', _) if plus_is_space => out.push(b' '),
            (b, _) => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests;

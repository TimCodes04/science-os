use std::io::{self, BufRead, Write};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use scios_store::ScienceStore;

use crate::methods::{dispatch, Caller, RpcError};
use crate::schema::tools;

#[derive(Debug, Deserialize)]
pub struct Request {
    #[serde(default)]
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Serialize)]
pub struct Response {
    jsonrpc: &'static str,
    id: Value,
    #[serde(flatten)]
    outcome: Outcome,
}

#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
enum Outcome {
    Result(Value),
    Error(RpcError),
}

impl Response {
    pub fn new(id: Value, result: Result<Value, RpcError>) -> Self {
        let outcome = match result {
            Ok(value) => Outcome::Result(value),
            Err(error) => Outcome::Error(error),
        };
        Self { jsonrpc: "2.0", id, outcome }
    }

    pub fn parse_error(e: &serde_json::Error) -> Self {
        Self::new(Value::Null, Err(RpcError::new(-32700, format!("parse error: {e}"))))
    }
}

/// Handle one MCP message. `None` for notifications, which get no reply.
pub fn handle_mcp(request: Request, signs_locally: bool, call: impl FnOnce(&str, Value) -> Result<Value, RpcError>) -> Option<Response> {
    let id = request.id?;
    let result = match request.method.as_str() {
        "initialize" => Ok(json!({
            "protocolVersion": "2024-11-05",
            "capabilities": { "tools": { "listChanged": false } },
            "serverInfo": { "name": "science-os", "version": env!("CARGO_PKG_VERSION") }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools(signs_locally) })),
        "tools/call" => {
            let name = request.params["name"].as_str().unwrap_or("");
            let (text, is_error) = match call(name, request.params["arguments"].clone()) {
                Ok(value) => {
                    let failed = value.get("ok") == Some(&json!(false));
                    let text = match value {
                        Value::String(text) => text,
                        other => serde_json::to_string_pretty(&other).unwrap_or_default(),
                    };
                    (text, failed)
                }
                Err(e) => (e.message, true),
            };
            Ok(json!({ "isError": is_error, "content": [{ "type": "text", "text": text }] }))
        }
        other => Err(RpcError::new(-32601, format!("unknown method \"{other}\""))),
    };
    Some(Response::new(id, result))
}

fn write_line(out: &mut impl Write, response: &Response) -> io::Result<()> {
    serde_json::to_writer(&mut *out, response)?;
    out.write_all(b"\n")?;
    out.flush()
}

pub fn serve_mcp_stdio(store: &mut ScienceStore) -> io::Result<()> {
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Request>(&line) {
            Err(e) => Some(Response::parse_error(&e)),
            Ok(request) => handle_mcp(request, true, |name, args| dispatch(store, Caller::LocalAgent, name, args)),
        };
        if let Some(response) = response {
            write_line(&mut out, &response)?;
        }
    }
    Ok(())
}

/// Newline-delimited JSON-RPC on a socket only this user can open.
#[cfg(unix)]
pub fn serve_unix_daemon(store: ScienceStore, socket_path: &std::path::Path) -> io::Result<()> {
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::sync::{Arc, Mutex, PoisonError};

    if let Ok(meta) = std::fs::symlink_metadata(socket_path) {
        if !meta.file_type().is_socket() {
            return Err(io::Error::other(format!("{} exists and is not a socket", socket_path.display())));
        }
        if UnixStream::connect(socket_path).is_ok() {
            return Err(io::Error::other(format!("a daemon is already listening on {}", socket_path.display())));
        }
        std::fs::remove_file(socket_path)?;
    }
    let listener = UnixListener::bind(socket_path)?;
    std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o600))?;
    eprintln!("science-os listening on {}", socket_path.display());

    let store = Arc::new(Mutex::new(store));
    for stream in listener.incoming() {
        let stream = stream?;
        let store = Arc::clone(&store);
        std::thread::spawn(move || -> io::Result<()> {
            let mut writer = stream.try_clone()?;
            for line in io::BufReader::new(stream).lines() {
                let line = line?;
                if line.trim().is_empty() {
                    continue;
                }
                let response = match serde_json::from_str::<Request>(&line) {
                    Err(e) => Response::parse_error(&e),
                    Ok(r) => {
                        let mut store = store.lock().unwrap_or_else(PoisonError::into_inner);
                        Response::new(r.id.unwrap_or(Value::Null), dispatch(&mut store, Caller::Local, &r.method, r.params))
                    }
                };
                write_line(&mut writer, &response)?;
            }
            Ok(())
        });
    }
    Ok(())
}

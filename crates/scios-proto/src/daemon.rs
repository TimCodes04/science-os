use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::Path;

use serde_json::Value;

use scios_store::ScienceStore;

use crate::rpc::{dispatch_rpc, JsonRpcRequest, JsonRpcResponse};

pub fn serve_unix_daemon(store: &mut ScienceStore, socket_path: &Path) -> io::Result<()> {
    if socket_path.exists() {
        fs::remove_file(socket_path)?;
    }
    if let Some(parent) = socket_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let listener = UnixListener::bind(socket_path)?;
    fs::set_permissions(socket_path, fs::Permissions::from_mode(0o600))?;
    eprintln!(
        "science-os JSON-RPC 2.0 Unix daemon listening on {}",
        socket_path.display()
    );

    for stream_res in listener.incoming() {
        let stream = match stream_res {
            Ok(s) => s,
            Err(e) => {
                eprintln!("Accept error: {e}");
                continue;
            }
        };

        let mut writer = match stream.try_clone() {
            Ok(s) => s,
            Err(e) => {
                eprintln!("Stream clone error: {e}");
                continue;
            }
        };
        let reader = BufReader::new(stream);

        for line_res in reader.lines() {
            let line = match line_res {
                Ok(l) => l,
                Err(_) => break,
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            let resp = match serde_json::from_str::<JsonRpcRequest>(trimmed) {
                Ok(req) => {
                    let id = req.id.unwrap_or(Value::Null);
                    let params = req.params.unwrap_or(Value::Null);
                    match dispatch_rpc(store, &req.method, params) {
                        Ok(result) => JsonRpcResponse::ok(id, result),
                        Err(e) => JsonRpcResponse::err(id, e.code, e.message, e.data),
                    }
                }
                Err(e) => JsonRpcResponse::err(
                    Value::Null,
                    -32700,
                    format!("Parse error: {e}"),
                    None,
                ),
            };

            if serde_json::to_writer(&mut writer, &resp).is_err()
                || writer.write_all(b"\n").is_err()
                || writer.flush().is_err()
            {
                break;
            }
        }
    }

    Ok(())
}

use super::*;
use scios_core::*;
use scios_store::sign_payload;

struct Node {
    _dir: tempfile::TempDir,
    addr: SocketAddr,
}

fn node(change: impl FnOnce(&mut HttpServerConfig, &Path)) -> Node {
    let dir = tempfile::tempdir().unwrap();
    let mut config = HttpServerConfig { port: 0, ..Default::default() };
    change(&mut config, dir.path());
    let store = ScienceStore::init(dir.path()).unwrap();
    let server = Server::bind(store, config).unwrap();
    let addr = server.local_addr().unwrap();
    thread::spawn(move || server.run());
    Node { _dir: dir, addr }
}

impl Node {
    fn raw(&self, text: &str) -> (String, String) {
        let mut stream = TcpStream::connect(self.addr).unwrap();
        stream.write_all(text.as_bytes()).unwrap();
        let mut out = Vec::new();
        let _ = stream.read_to_end(&mut out);
        let out = String::from_utf8_lossy(&out).into_owned();
        let (head, body) = out.split_once("\r\n\r\n").unwrap_or((&out, ""));
        (head.to_string(), body.to_string())
    }

    fn get(&self, path: &str) -> (String, String) {
        self.raw(&format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n"))
    }

    fn post(&self, path: &str, token: Option<&str>, body: &Value) -> (String, Value) {
        let auth = token.map(|t| format!("Authorization: Bearer {t}\r\n")).unwrap_or_default();
        let body = body.to_string();
        let (head, body) = self.raw(&format!(
            "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\n{auth}Content-Length: {}\r\n\r\n{body}",
            body.len()
        ));
        (head, serde_json::from_str(&body).unwrap_or(Value::Null))
    }

    fn rpc(&self, method: &str, params: Value) -> Result<Value, String> {
        let (_, v) = self.post("/rpc", None, &json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }));
        match v.get("error") {
            Some(e) => Err(e["message"].as_str().unwrap_or("").to_string()),
            None => Ok(v["result"].clone()),
        }
    }

    fn publish(&self, key: &PqKeypair, author: &str, operations: Value) -> Result<Value, String> {
        let proposal = json!({ "author": author, "author_kind": "human", "message": "m", "operations": operations });
        let prepared = self.rpc("prepare_commit", json!({ "key_id": key.key_id, "proposal": proposal }))?;
        assert_eq!(prepared["valid"], true, "{prepared}");
        let commit = sign_payload(prepared["payload"].as_str().unwrap(), key).unwrap();
        self.rpc("submit_commit", json!({ "commit": commit }))
    }

    fn register(&self, key: &PqKeypair, handle: &str) -> Result<Value, String> {
        let signature = sign_digest(&registration_digest(handle, &key.key_id), key).unwrap();
        self.rpc("register_member", json!({ "handle": handle, "author_kind": "human", "signature": signature }))
    }
}

fn finding(slug: &str) -> Value {
    json!([{ "op": "add_unit", "id": slug, "kind": "finding", "title": slug, "body": "b" }])
}

#[test]
fn nobody_publishes_without_their_own_registered_key() {
    let closed = node(|_, _| {});
    let key = generate_keypair().unwrap();
    let anonymous = json!({ "author": "mpi-lab", "message": "m", "operations": finding("f") });
    assert!(closed.rpc("commit_diff", anonymous.clone()).unwrap_err().contains("doesn't sign for anyone"));
    assert!(closed.rpc("submit_diff", anonymous).is_err());
    assert!(closed.register(&key, "alice").unwrap_err().contains("closed"));
    assert!(closed.publish(&key, "alice", finding("f")).unwrap_err().contains("isn't registered"));

    let open = node(|c, _| c.open_registration = true);
    open.register(&key, "alice").unwrap();
    assert_eq!(open.publish(&key, "alice", finding("f")).unwrap()["ok"], true);
    // Not under someone else's name, and not over someone else's name.
    assert!(open.publish(&key, "richard-feynman", finding("g")).unwrap_err().contains("registered as \"alice\""));
    let mallory = generate_keypair().unwrap();
    assert!(open.register(&mallory, "alice").unwrap_err().contains("taken"));
    open.register(&mallory, "mallory").unwrap();
    let steal = json!([{ "op": "update_unit", "id": "f", "body": "rewritten" }]);
    let proposal = json!({ "author": "mallory", "author_kind": "human", "message": "m", "operations": steal });
    let r = open.rpc("prepare_commit", json!({ "key_id": mallory.key_id, "proposal": proposal })).unwrap();
    assert_eq!(r["errors"][0]["rule_id"], "R2_OWNERSHIP");
}

#[test]
fn stale_commits_are_sent_back() {
    let n = node(|c, _| c.open_registration = true);
    let key = generate_keypair().unwrap();
    n.register(&key, "alice").unwrap();
    let proposal = |slug: &str| json!({ "key_id": key.key_id, "proposal": { "author": "alice", "author_kind": "human", "message": "m", "operations": finding(slug) } });
    let early = n.rpc("prepare_commit", proposal("early")).unwrap();
    n.publish(&key, "alice", finding("first")).unwrap();
    let commit = sign_payload(early["payload"].as_str().unwrap(), &key).unwrap();
    let out = n.rpc("submit_commit", json!({ "commit": commit })).unwrap();
    assert_eq!((out["ok"].clone(), out["validation"]["errors"][0]["rule_id"].clone()), (json!(false), json!("STALE_PARENTS")));
}

#[test]
fn sync_needs_the_operator_key_and_moves_everything() {
    let a = node(|c, _| c.open_registration = true);
    let key = generate_keypair().unwrap();
    a.register(&key, "alice").unwrap();
    a.publish(&key, "alice", finding("f")).unwrap();
    let (_, bundle) = a.post("/sync/pull", None, &json!({}));
    assert_eq!(bundle["commits"].as_array().unwrap().len(), 1);
    let b = node(|c, _| c.operator_key = Some("op-secret".into()));
    for token in [None, Some("wrong")] {
        assert!(b.post("/sync/push", token, &bundle).0.contains("403"));
    }
    let (head, report) = b.post("/sync/push", Some("op-secret"), &bundle);
    assert!(head.contains("200") && report["imported_commits"] == 1, "{head} {report}");
    assert!(b.get("/api/get_unit?id=f").1.contains("\"author\":\"alice\""));
}

#[test]
fn hostile_web_pages_are_kept_out() {
    let n = node(|c, _| c.open_registration = true);
    let body = r#"{"id":1,"method":"health"}"#;
    let post = |host: &str, kind: &str| {
        n.raw(&format!("POST /rpc HTTP/1.1\r\nHost: {host}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\r\n{body}", body.len())).0
    };
    assert!(post("localhost:1", "text/plain").contains("415"));
    assert!(post("evil.example", "application/json").contains("421"));
    let ok = post("127.0.0.1:1", "application/json");
    assert!(ok.contains("200 OK") && !ok.contains("Access-Control-Allow-Origin"));
}

#[test]
fn malformed_requests_do_not_hurt() {
    let n = node(|_, _| {});
    let long = format!("GET / HTTP/1.1\r\nX: {}\r\n\r\n", "a".repeat(40_000));
    for bad in [
        "POST /rpc HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 99999999999\r\n\r\n",
        "POST /rpc HTTP/1.1\r\nHost: localhost\r\nContent-Length: -1\r\n\r\n",
        "POST /rpc HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
        "\r\n\r\n",
        long.as_str(),
    ] {
        n.raw(bad);
    }
    let (head, status) = n.get("/health");
    assert!(head.contains("200 OK") && status.contains(r#""root":"""#), "the server's folder must not be shown: {status}");
}

#[test]
fn web_app_is_served_without_leaking_files() {
    let n = node(|c, dir| {
        let web = dir.join("web");
        std::fs::create_dir_all(web.join("assets")).unwrap();
        std::fs::write(web.join("index.html"), "<app>").unwrap();
        std::fs::write(web.join("assets/a.js"), "js").unwrap();
        std::fs::write(dir.join("secret.txt"), "secret").unwrap();
        c.web_dir = Some(web);
    });
    let (head, body) = n.get("/doi/10.1038/44348");
    assert!(body == "<app>" && head.contains("Content-Security-Policy"));
    assert_eq!(n.get("/assets/a.js").1, "js");
    assert!(n.get("/assets/missing.js").0.contains("404"));
    for path in ["/../secret.txt", "/%2e%2e/secret.txt", "/..%2fsecret.txt", "/assets/../../secret.txt"] {
        assert!(!n.get(path).1.contains("secret"), "{path}");
    }
    assert!(n.get("/blob/..%2f..%2fconfig.json").0.contains("400"));
}

#[test]
fn writes_are_rate_limited_and_events_are_sent() {
    let n = node(|c, _| {
        c.open_registration = true;
        c.max_writes_per_minute = 4;
    });
    let mut events = TcpStream::connect(n.addr).unwrap();
    events.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    events.write_all(b"GET /events HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
    let mut reader = BufReader::new(events);
    let mut next = |wanted: &str| {
        let mut line = String::new();
        while !line.starts_with(wanted) {
            line.clear();
            assert!(reader.read_line(&mut line).unwrap() > 0);
        }
    };
    next("event: connected");
    let key = generate_keypair().unwrap();
    n.register(&key, "alice").unwrap();
    n.publish(&key, "alice", finding("f")).unwrap();
    next("event: commit");
    n.rpc("verify_integrity", Value::Null).unwrap();
    assert!(n.rpc("verify_integrity", Value::Null).unwrap_err().contains("too many"));
    assert!(n.rpc("query_graph", json!({ "search": "f" })).is_ok());
}

#[test]
fn remote_mcp_describes_every_operation_and_hides_local_signing() {
    let n = node(|_, _| {});
    let (_, v) = n.post("/mcp", None, &json!({ "id": 1, "method": "tools/list" }));
    let tools = v["result"]["tools"].as_array().unwrap();
    let find = |name: &str| tools.iter().find(|t| t["name"] == name);
    assert!(find("submit_diff").is_none());
    let ops = &find("validate_diff").unwrap()["inputSchema"]["properties"]["operations"]["items"]["oneOf"];
    assert_eq!(ops.as_array().unwrap().len(), 8);
    // Every field the schema offers is one the parser accepts, and vice versa.
    let mut offered: Vec<&str> = ops[0]["properties"].as_object().unwrap().keys().map(String::as_str).collect();
    let mut accepted: Vec<&str> = scios_core::CONTENT_FIELDS.iter().copied().chain(["op", "id", "kind"]).collect();
    offered.sort();
    accepted.sort();
    assert_eq!(offered, accepted);
    // Every tool listed exists.
    for t in tools {
        let (_, r) = n.post("/mcp", None, &json!({ "id": 1, "method": "tools/call", "params": { "name": t["name"], "arguments": {} } }));
        assert!(!r["result"]["content"][0]["text"].as_str().unwrap().contains("unknown method"), "{}", t["name"]);
    }
}

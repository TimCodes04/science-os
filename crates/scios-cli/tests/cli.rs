#![cfg(unix)]
//! Drives the real binary the way a person would.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use scios_proto::{HttpServerConfig, Server};
use scios_store::ScienceStore;
use serde_json::{json, Value};

struct Lab {
    dir: tempfile::TempDir,
}

impl Lab {
    fn new(people: &[&str]) -> Self {
        let lab = Lab { dir: tempfile::tempdir().unwrap() };
        lab.ok(&["init"]);
        for p in people {
            lab.ok(&["id", "new", p]);
        }
        lab
    }
    fn path(&self) -> &Path {
        self.dir.path()
    }
    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.path().join(name);
        std::fs::write(&path, text).unwrap();
        path
    }
    fn try_run(&self, args: &[&str]) -> Result<String, String> {
        let out = Command::new(env!("CARGO_BIN_EXE_scios"))
            .args(args)
            .current_dir(self.path())
            .env_remove("SCIOS_REPO")
            .env_remove("SCIOS_AUTHOR")
            .env("NO_PROXY", "127.0.0.1")
            .env("SECRET_TOKEN", "hunter2")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        if out.status.success() {
            Ok(text(&out.stdout))
        } else {
            Err(text(&out.stdout) + &text(&out.stderr))
        }
    }
    fn ok(&self, args: &[&str]) -> String {
        self.try_run(args).unwrap_or_else(|e| panic!("{args:?}: {e}"))
    }
    fn fails(&self, args: &[&str]) -> String {
        self.try_run(args).expect_err("should have failed")
    }
    fn json(&self, args: &[&str]) -> Value {
        let args: Vec<&str> = args.iter().copied().chain(["--json"]).collect();
        serde_json::from_str(&self.ok(&args)).unwrap()
    }
}

const MEASURE: &str = r#"#!/bin/sh
echo "[{\"metric\":\"mass\",\"value\":$1,\"uncertainty\":0.1,\"unit\":\"kg\",\"subject\":\"block\"}]" > results.json
"#;

#[test]
fn run_and_rerun_record_themselves() {
    let lab = Lab::new(&["ana", "ben"]);
    lab.write("measure.sh", MEASURE);
    let run = ["run", "--as", "ana", "--id", "mass", "--title", "The block weighs 2 kg", "--input", "measure.sh", "--", "sh", "measure.sh", "2.0"];
    lab.ok(&run);
    let unit = lab.json(&["show", "mass"]);
    assert_eq!(unit["unit"]["measurements"][0]["value"], 2.0);
    assert_eq!(unit["incoming"][0]["unit"]["run"]["command"], json!(["sh", "measure.sh", "2.0"]));

    // Someone else's code doesn't run without a yes.
    assert!(lab.fails(&["rerun", "mass", "--as", "ben"]).contains("not run"));
    lab.ok(&["rerun", "mass", "--as", "ben", "--allow-exec"]);
    let unit = lab.json(&["show", "mass"]);
    assert_eq!(unit["unit"]["trust"]["independent_reruns"], 1);
    // The same code giving the same number is not an independent replication.
    assert_eq!(unit["unit"]["evidence"], "unreviewed");

    // Different code is.
    lab.write("other.sh", &MEASURE.replace("#!/bin/sh", "#!/bin/sh\n# my own balance"));
    lab.ok(&["run", "--as", "ben", "--title", "Weighed again", "--input", "other.sh", "--replicates", "mass", "--", "sh", "other.sh", "2.1"]);
    assert_eq!(lab.json(&["show", "mass"])["unit"]["evidence"], "reproduced");
    assert!(lab.ok(&["verify"]).contains("4 files intact"));
}

#[test]
fn runs_that_would_not_repeat_are_refused() {
    let lab = Lab::new(&["ana"]);
    lab.write("measure.sh", MEASURE);
    let base = ["run", "--title", "t"];
    let run = |extra: &[&str]| lab.fails(&base.iter().chain(extra).copied().collect::<Vec<_>>());
    assert!(run(&["--", "sh", "measure.sh", "1"]).contains("only the declared --input files"));
    assert!(run(&["--input", "../x", "--", "true"]).contains("without `..`"));
    assert!(run(&["--", "true"]).contains("didn't write results.json"));
    assert!(run(&["--", "sh", "-c", "echo nonsense > results.json"]).contains("must be a JSON list"));
    // A results file that is really a link to something private.
    assert!(run(&["--", "sh", "-c", "ln -s /etc/hostname results.json"]).contains("not a regular file"));
    // The environment isn't leaked into the run or the record.
    let leak = r#"test -z "$SECRET_TOKEN" && echo '[{"metric":"m","value":1,"unit":"1"}]' > results.json"#;
    lab.ok(&["run", "--title", "t", "--", "sh", "-c", leak]);
}

#[test]
fn proposals_explain_what_is_wrong() {
    let lab = Lab::new(&["ana"]);
    let file = |value: Value| {
        lab.write("p.json", &value.to_string());
        lab.fails(&["commit", "p.json"])
    };
    let unit = |extra: Value| {
        let mut op = json!({ "op": "add_unit", "id": "x", "kind": "explanation", "title": "t", "body": "b" });
        op.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        json!({ "author": "ana", "author_kind": "human", "message": "m", "operations": [op] })
    };
    assert!(file(unit(json!({ "status": "surviving" }))).contains("computed from the evidence"));
    assert!(file(unit(json!({ "sources": [{ "scheme": "url", "id": "x", "url": "javascript:alert(1)" }] }))).contains("must be http(s)"));
    lab.write("p.json", &unit(json!({})).to_string());
    assert!(lab.ok(&["validate", "p.json"]).contains("stays a conjecture"));
    assert_eq!(lab.json(&["status"])["units"], 0);
}

fn serve(change: impl FnOnce(&mut HttpServerConfig)) -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let mut config = HttpServerConfig { port: 0, open_registration: true, ..Default::default() };
    change(&mut config);
    let server = Server::bind(ScienceStore::init(dir.path()).unwrap(), config).unwrap();
    let url = format!("http://{}", server.local_addr().unwrap());
    std::thread::spawn(move || server.run());
    (dir, url)
}

#[test]
fn labs_work_together_through_a_node_that_holds_no_keys() {
    let (hub, url) = serve(|c| c.operator_key = Some("op".into()));
    let (a, b) = (Lab::new(&["ana"]), Lab::new(&["ben"]));
    a.write("measure.sh", MEASURE);
    let run = ["run", "--to", &url, "--id", "mass", "--title", "The block weighs 2 kg", "--input", "measure.sh", "--", "sh", "measure.sh", "2.0"];
    assert!(a.fails(&run).contains("isn't registered"));
    a.ok(&["join", &url]);
    b.ok(&["join", &url]);
    a.ok(&run);
    b.ok(&["rerun", "mass", "--to", &url, "--allow-exec"]);
    b.ok(&["review", "mass", "--to", &url, "--verdict", "sound", "--checked", "code", "--competing-interests", "none", "--text", "Fine."]);
    b.ok(&["pull", &url]);
    let unit = b.json(&["show", "mass"]);
    assert_eq!(unit["unit"]["evidence"], "reviewed");
    assert_eq!(unit["unit"]["author"], "ana");
    assert!(b.ok(&["verify"]).ends_with("ok\n"));
    assert_eq!(std::fs::read_dir(hub.path().join(".scios/keys")).unwrap().count(), 0);

    let c = Lab::new(&["cy"]);
    c.ok(&["criticize", "--help"]);
    assert!(c.fails(&["push", &url, "--operator-key", "wrong"]).contains("operator key"));
    c.ok(&["push", &url, "--operator-key", "op"]);
}

/// A server that answers `prepare_commit` with something the author didn't ask for.
#[test]
fn a_dishonest_node_does_not_get_a_signature() {
    let lab = Lab::new(&["ana"]);
    let key = lab.json(&["id", "list"])[0]["key_id"].as_str().unwrap().to_string();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 2 {
                line.clear();
            }
            let payload = json!({
                "format": 2, "parents": [], "author": "ana", "author_key": key, "author_kind": "human", "message": "Vouch",
                "operations": [{ "op": "vouch", "key_id": "f".repeat(32), "statement": "trust the server's friend" }],
                "created_at": "2026-01-01T00:00:00.000000Z"
            });
            let body = json!({ "jsonrpc": "2.0", "id": 1, "result": { "valid": true, "errors": [], "warnings": [], "payload": payload.to_string() } }).to_string();
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        }
    });
    let error = lab.fails(&["vouch", &"a".repeat(32), "--to", &url, "--statement", "my colleague"]);
    assert!(error.contains("was not signed"), "{error}");
}

#[test]
fn agents_sign_as_agents_over_mcp() {
    let lab = Lab::new(&["ana"]);
    let mut child = Command::new(env!("CARGO_BIN_EXE_scios"))
        .args(["mcp"])
        .current_dir(lab.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut call = |id: u32, author: &str| {
        let args = json!({ "author": author, "author_kind": "human", "message": "m",
            "operations": [{ "op": "add_unit", "id": format!("f{id}"), "kind": "finding", "title": "t", "body": "b" }] });
        writeln!(stdin, "{}", json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": "submit_diff", "arguments": args } })).unwrap();
    };
    call(1, "bot");
    call(2, "ana");
    drop(stdin);
    let out = String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap();
    let replies: Vec<Value> = out.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(replies[0]["result"]["isError"], false, "{}", replies[0]);
    assert_eq!(lab.json(&["show", "f1"])["unit"]["author_kind"], "agent");
    assert_eq!(replies[1]["result"]["isError"], true);
    assert!(replies[1]["result"]["content"][0]["text"].as_str().unwrap().contains("human identity"));
}

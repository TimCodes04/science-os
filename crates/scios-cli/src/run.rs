//! `scios run` and `scios rerun`: contributions that come out of doing the work,
//! instead of being written up afterwards.
//!
//! A run happens in an empty folder holding only the declared inputs. If it works
//! there, someone else can repeat it. This is not a sandbox: the command has all
//! of the user's permissions, so `rerun` shows it and asks first.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use scios_core::{
    hash_bytes, is_safe_relative_path, ArtifactRef, Measurement, RunInput, RunSpec,
};
use serde::Deserialize;

use crate::Res;

pub struct RunOutput {
    pub measurements: Vec<Measurement>,
    pub results: Vec<u8>,
    pub log: Vec<u8>,
}

/// Variables a program usually can't start without. Anything else that matters
/// has to be declared, so it ends up in the record.
const PASSED_THROUGH: &[&str] = &["PATH", "HOME", "LANG", "TMPDIR", "SYSTEMROOT", "USERPROFILE"];

pub fn collect_inputs(paths: &[String]) -> Res<(Vec<RunInput>, Vec<Vec<u8>>)> {
    let mut inputs = Vec::new();
    let mut files = Vec::new();
    for path in paths {
        if !is_safe_relative_path(path) {
            return Err(format!("input \"{path}\" must be a path below the current folder, without `..`").into());
        }
        let bytes = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
        if bytes.len() > scios_store::MAX_BLOB_BYTES {
            return Err(format!("{path} is too large to store").into());
        }
        inputs.push(RunInput { path: path.clone(), blake3: hash_bytes(&bytes) });
        files.push(bytes);
    }
    Ok((inputs, files))
}

pub fn execute(spec: &RunSpec, files: &[Vec<u8>]) -> Res<RunOutput> {
    let dir = tempfile::tempdir()?;
    for (input, bytes) in spec.inputs.iter().zip(files) {
        // Checked when published, and again here because this writes to disk.
        if !is_safe_relative_path(&input.path) || hash_bytes(bytes) != input.blake3 {
            return Err(format!("refusing input \"{}\"", input.path).into());
        }
        let path = dir.path().join(&input.path);
        fs::create_dir_all(path.parent().expect("a file inside the run folder"))?;
        fs::write(path, bytes)?;
    }
    if !is_safe_relative_path(&spec.results_path) {
        return Err("refusing the results path".into());
    }
    let log_path = dir.path().join(".scios-log");
    let log = fs::File::create(&log_path)?;
    let (program, args) = spec.command.split_first().ok_or("the command is empty")?;
    let status = Command::new(program)
        .args(args)
        .current_dir(dir.path())
        .env_clear()
        .envs(PASSED_THROUGH.iter().filter_map(|k| Some((k, std::env::var_os(k)?))))
        .envs(&spec.environment)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .status()
        .map_err(|e| format!("couldn't start \"{program}\": {e}"))?;
    let mut log = fs::read(&log_path)?;
    if !status.success() {
        let tail = String::from_utf8_lossy(&log[log.len().saturating_sub(2000)..]).into_owned();
        return Err(format!("the command failed ({status}). It ran in an empty folder with only the declared --input files.\n{tail}").into());
    }
    log.truncate(1024 * 1024);
    let results = read_results(&dir.path().join(&spec.results_path), &spec.results_path)?;
    let measurements = parse_results(&results)?;
    Ok(RunOutput { measurements, results, log })
}

fn read_results(path: &Path, name: &str) -> Res<Vec<u8>> {
    // Not through a link, which could point at any file of the user's.
    let meta = fs::symlink_metadata(path).map_err(|_| format!("the command didn't write {name}"))?;
    if !meta.is_file() || meta.len() > scios_store::MAX_BLOB_BYTES as u64 {
        return Err(format!("{name} is not a regular file of reasonable size").into());
    }
    Ok(fs::read(path)?)
}

fn parse_results(bytes: &[u8]) -> Res<Vec<Measurement>> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Results {
        Many(Vec<Measurement>),
        One(Box<Measurement>),
    }
    let measurements = match serde_json::from_slice(bytes) {
        Ok(Results::Many(m)) => m,
        Ok(Results::One(m)) => vec![*m],
        Err(_) => {
            return Err(concat!(
                "the results file must be a JSON list like\n",
                r#"  [{"metric": "critical_temperature", "value": 92.1, "uncertainty": 0.3, "unit": "K", "subject": "YBCO sample 4"}]"#
            )
            .into())
        }
    };
    if measurements.is_empty() {
        return Err("the results file is empty".into());
    }
    Ok(measurements)
}

pub fn environment(declared: &[String]) -> Res<BTreeMap<String, String>> {
    declared
        .iter()
        .map(|pair| match pair.split_once('=') {
            Some((k, v)) => Ok((k.to_string(), v.to_string())),
            None => Ok((pair.clone(), std::env::var(pair).map_err(|_| format!("{pair} is not set"))?)),
        })
        .collect()
}

pub fn artifacts(output: &RunOutput, results_path: &str) -> (Vec<ArtifactRef>, Vec<Vec<u8>>) {
    let mut refs = Vec::new();
    let mut files = Vec::new();
    for (label, kind, bytes) in [(results_path, "data", &output.results), ("log", "log", &output.log)] {
        if !bytes.is_empty() {
            let hash = hash_bytes(bytes);
            refs.push(ArtifactRef { label: label.to_string(), kind: kind.to_string(), uri: format!("blake3:{hash}"), blake3: Some(hash) });
            files.push(bytes.clone());
        }
    }
    (refs, files)
}

pub fn show_command(spec: &RunSpec) -> String {
    let quote = |s: &String| {
        if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:,".contains(c)) {
            s.clone()
        } else {
            format!("{s:?}")
        }
    };
    spec.command.iter().map(quote).collect::<Vec<_>>().join(" ")
}

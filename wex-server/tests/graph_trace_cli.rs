use std::io::Write;
use std::process::{Command, Output, Stdio};

use serde_json::{json, Value};
use wex_sp_parity::graph::MAX_CONFIG_BYTES;

const INPUT: &str = r#"{
  "format": "fixed-pulse-v1",
  "nodes": ["producer", "sink"],
  "edges": [{"from": "producer", "to": "sink", "weight": 1}],
  "source": "producer",
  "route": "copy",
  "amount": 0.5,
  "rounds": 3,
  "observers": ["sink", "producer"]
}"#;

fn pipe(bytes: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_graph-trace"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn reads_one_stdin_snapshot_and_emits_versioned_rounds_in_observer_order() {
    let result = pipe(INPUT.as_bytes());
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(result.stdout, pipe(INPUT.as_bytes()).stdout);
    let json: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(json, json!({
        "format": "fixed-pulse-trace-v1",
        "observers": ["sink", "producer"],
        "clipped_values": 0,
        "rounds": [
            {"round": 1, "signals": [0.0, 0.5]},
            {"round": 2, "signals": [0.5, 0.0]},
            {"round": 3, "signals": [0.0, 0.0]},
        ]
    }));
}

#[test]
fn rejects_concatenated_and_unsupported_snapshots_without_partial_output() {
    let mut unsupported: Value = serde_json::from_str(INPUT).unwrap();
    unsupported["delay"] = json!(2);
    for invalid in [format!("{INPUT}\n{INPUT}"), unsupported.to_string(), "{".to_owned(),
        " ".repeat(MAX_CONFIG_BYTES + 1)] {
        let result = pipe(invalid.as_bytes());
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
        assert!(!result.stderr.is_empty());
    }
}

#[test]
fn rejects_file_arguments() {
    let result = Command::new(env!("CARGO_BIN_EXE_graph-trace"))
        .arg("input.json")
        .stdin(Stdio::null())
        .output().unwrap();
    assert!(!result.status.success());
    assert!(result.stdout.is_empty());
    assert!(String::from_utf8_lossy(&result.stderr).contains("usage:"));
}

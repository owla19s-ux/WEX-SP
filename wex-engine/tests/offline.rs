use serde_json::{json, Value};
use std::{io::Write, process::{Command, Output, Stdio}};
use wex_protocol::Report;

fn run(plan: Value) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_wex-engine"))
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().unwrap();
    child.stdin.take().unwrap().write_all(&serde_json::to_vec(&plan).unwrap()).unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn offline_graph_and_mechanism_reports() {
    for (plan, channel, expected) in [
        (json!({"format":"fixed-pulse-v1","nodes":["a"],"source":"a","amount":2,
                "observers":["a"],"rounds":2,"edges":[],"route":"copy"}), "a", 0.),
        (json!({"format":"capacity-probe-v2","inputs":[[10,0],[0,0]],"capacity":5,
                "depth":1,"gain":2,"retain":0,"threshold":8}), "output", 10.),
        (json!({"format":"clock-probe-v2","inputs":[[3,0.5,0],[0,0,0]]}), "output_1", 3.),
    ] {
        let output = run(plan);
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let report: Report = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report.rounds, 2);
        let obs = report.observations.iter().find(|o| o.cell == channel).unwrap();
        assert_eq!(obs.signal[1], expected);
    }
}

#[test]
fn unsupported_fields_never_emit_a_report() {
    let output = run(json!({"format":"clock-probe-v2","inputs":[[1,1,0]],"extra":true}));
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
}

use std::io::Write;
use std::process::{Command, Output, Stdio};

use serde_json::{json, Value};
fn pipe(bytes: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mechanism-trace"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    child.wait_with_output().unwrap()
}

fn execute(request: &Value) -> Value {
    let output = pipe(&serde_json::to_vec(request).unwrap());
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn fresh_process_step_resume_and_replay() {
    for plan in [
        json!({"format":"capacity-probe-v1","capacity":1,"depth":1,
               "inputs":[[3,-1],[1,2],[0,0],[0,0],[0,0]]}),
        json!({"format":"clock-probe-v1",
               "inputs":[[2,1,0],[3,1,1],[4,0,0],[5,1,1],[6,0,0]]}),
    ] {
        let mut request = json!({"plan":plan,"until":5});
        let full = execute(&request);
        assert_eq!(execute(&request), full);
        for until in 1usize..=5 {
            request["until"] = json!(until);
            let part = execute(&request);
            assert_eq!(part["frames"], json!([full["frames"][until - 1]]));
            request["checkpoint"] = part["checkpoint"].clone();
        }
        assert_eq!(request["checkpoint"], full["checkpoint"]);
        request["checkpoint"]["round"] = json!(1);
        assert!(!pipe(request.to_string().as_bytes()).status.success());
    }
}

#[test]
fn rejects_unknown_fields_and_invalid_bounds() {
    let mut request = json!({"plan":{"format":"clock-probe-v1","inputs":[[0,0,0]]},"until":2});
    assert!(!pipe(request.to_string().as_bytes()).status.success());
    request["until"] = json!(1);
    request["plan"]["delay"] = json!(1);
    assert!(!pipe(request.to_string().as_bytes()).status.success());
}

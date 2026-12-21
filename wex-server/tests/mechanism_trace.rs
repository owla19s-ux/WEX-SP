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

#[test]
fn receiver_order_and_unlimited_capacity_are_versioned() {
    for (capacity, expected) in [(5, 10.), (0, 20.)] {
        let plan = json!({"format":"capacity-probe-v2","capacity":capacity,"depth":1,
            "gain":2,"retain":0,"threshold":8,"inputs":[[10,0],[0,0],[0,0]]});
        let result = execute(&json!({"plan":plan,"until":3}));
        let frames = &result["frames"];
        assert_eq!(frames[1]["observation"]["output"], expected);
        assert_eq!(frames[2]["observation"]["output"], if capacity == 0 { 0. } else { 10. });
        let resumed = execute(&json!({"plan":plan,"until":2}));
        let tail = execute(&json!({"plan":plan,"until":3,"checkpoint":resumed["checkpoint"]}));
        assert_eq!(tail["frames"][0], frames[2]);
    }
}

#[test]
fn positive_clock_accepts_fractional_levels_without_retriggering() {
    let plan = json!({"format":"clock-probe-v2",
        "inputs":[[1,2,0],[2,3,0],[3,0,-1],[4,0.5,2],[0,0,0]]});
    let full = execute(&json!({"plan":plan,"until":5}));
    let frames = &full["frames"];
    for (i, out) in [[0.,0.],[1.,0.],[1.,0.],[1.,0.],[4.,1.]].iter().enumerate() {
        assert_eq!(frames[i]["observation"]["outputs"], json!(out));
    }
    let head = execute(&json!({"plan":plan,"until":2}));
    let tail = execute(&json!({"plan":plan,"until":5,"checkpoint":head["checkpoint"]}));
    assert_eq!(tail["frames"], json!([frames[2],frames[3],frames[4]]));
}

#[test]
fn signed_service_retention_threshold_and_clipping() {
    let request = json!({"plan":{"format":"capacity-probe-v2","capacity":2,"depth":2,
        "gain":2,"retain":0.5,"threshold":2,"inputs":[[3,0],[-1,0],[0,0],[0,0]]},"until":4});
    let result = execute(&request);
    let third = &result["frames"][2]["observation"];
    assert_eq!(third["actual"][0], 0.);
    assert_eq!(third["served"][0], 2.);
    assert_eq!(third["output"], 2.);
    assert_eq!(result["frames"][3]["observation"]["output"], 0.);
    let mut large = request;
    large["plan"]["capacity"] = json!(0);
    large["plan"]["inputs"][0][0] = json!(-1e9);
    let result = execute(&large);
    assert_eq!(result["frames"][1]["observation"]["output"], -1e9);
    assert_eq!(result["frames"][1]["observation"]["clipped"], true);
    large["plan"]["retain"] = json!(1.1);
    assert!(!pipe(large.to_string().as_bytes()).status.success());
}

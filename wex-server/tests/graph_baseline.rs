//! Reproducible Linux diagnostic. Timings never gate correctness.
#![cfg(target_os = "linux")]

use serde_json::json;
use std::{io::Write, process::Command, time::Instant};
use wex_sp_parity::graph::{run, run_from, Checkpoint};

fn median(mut samples: [u128; 3]) -> u128 {
    samples.sort_unstable();
    samples[1]
}

// Isolate the process high-water mark for each observer count and ring size.
#[test]
fn ring_baseline() {
    if let Ok(case) = std::env::var("WEX_RING_CHILD") {
        let (n, count) = case.split_once('/').unwrap();
        measure(n.parse().unwrap(), count.parse().unwrap());
        return;
    }
    for n in [100, 128, 500] {
        for count in [1, 32] {
            let result = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "ring_baseline", "--nocapture"])
                .env("WEX_RING_CHILD", format!("{n}/{count}"))
                .output().unwrap();
            assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
            let output = String::from_utf8(result.stdout).unwrap();
            let (_, row) = output.split_once("WEX_RING ").expect("missing measurement");
            writeln!(std::io::stdout().lock(), "WEX_RING {}", row.lines().next().unwrap()).unwrap();
        }
    }
}

fn measure(n: usize, count: usize) {
    assert!([100, 128, 500].contains(&n) && [1, 32].contains(&count));
    let nodes: Vec<_> = (0..n).map(|i| format!("n{i}")).collect();
    let edges: Vec<_> = (0..n).map(|i| json!({
        "from":nodes[i], "to":nodes[(i+1)%n], "weight":1
    })).collect();
    let spec = json!({
        "format":"fixed-pulse-v1", "nodes":nodes, "edges":edges, "source":"n0",
        "route":"copy", "amount":1, "rounds":1000, "observers":&nodes[..count]
    }).to_string();
    let mut saved = None;
    let expected = run_from(&spec, None, |round, values, report| {
        if round == 500 {
            saved = Some(Checkpoint { round, values:values.to_vec(), report:report.clone() });
        }
    }).unwrap();
    for (i, watch) in expected.observations.iter().enumerate() {
        for (t, &value) in watch.signal.iter().enumerate() {
            assert_eq!(value, if t % n == i { 1.0 } else { 0.0 });
        }
    }
    let cp = saved.unwrap();
    let mut compute = [0; 3];
    let mut encode = [0; 3];
    let mut decode = [0; 3];
    let mut resume = [0; 3];
    let mut bytes = 0;
    for i in 0..3 {
        let start = Instant::now();
        let full = run(&spec).unwrap();
        compute[i] = start.elapsed().as_nanos();
        assert_eq!(full, expected);
        let start = Instant::now();
        let data = serde_json::to_vec(&cp).unwrap();
        encode[i] = start.elapsed().as_nanos();
        bytes = data.len();
        let start = Instant::now();
        let restored = serde_json::from_slice(&data).unwrap();
        decode[i] = start.elapsed().as_nanos();
        let start = Instant::now();
        let result = run_from(&spec, Some(restored), |_,_,_| {}).unwrap();
        resume[i] = start.elapsed().as_nanos();
        assert_eq!(result, expected);
    }
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let peak = status.lines().find(|s| s.starts_with("VmHWM:")).unwrap()
        .split_whitespace().nth(1).unwrap();
    let ns = median(compute);
    println!("WEX_RING nodes={n} watches={count} debug={} rounds_s={} ns_round={} peak_kib={peak} cp_bytes={bytes} encode_us={} decode_us={} resume500_us={}",
        cfg!(debug_assertions), 1_000_000_000_000u128 / ns.max(1), ns / 1000,
        median(encode)/1000, median(decode)/1000, median(resume)/1000);
}

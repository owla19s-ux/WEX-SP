//! Offline fixed-pulse trace. Usage: graph-trace < normalized-pulse.json
//! This binary takes no file arguments and performs no network or store I/O.
use std::io::{self, Read, Write};
use std::process::ExitCode;

use serde_json::{json, Value};
use wex_sp_parity::graph::{self, MAX_CONFIG_BYTES};

fn trace(input: impl Read) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut source = Vec::new();
    input.take(MAX_CONFIG_BYTES as u64 + 1).read_to_end(&mut source)?;
    if source.len() > MAX_CONFIG_BYTES {
        return Err("specification is too large".into());
    }
    let report = graph::run(std::str::from_utf8(&source)?)?;
    let observers: Vec<&str> = report.observations.iter().map(|watch| watch.cell.as_str()).collect();
    let rounds: Vec<Value> = (0..report.rounds)
        .map(|i| {
            let signals: Vec<f64> = report.observations.iter().map(|watch| watch.signal[i]).collect();
            json!({"round": i + 1, "signals": signals})
        })
        .collect();
    let mut output = serde_json::to_vec(&json!({
        "format": "fixed-pulse-trace-v1",
        "observers": observers,
        "clipped_values": report.clipped_values,
        "rounds": rounds,
    }))?;
    output.push(b'\n');
    Ok(output)
}

fn main() -> ExitCode {
    if std::env::args_os().len() != 1 {
        eprintln!("usage: graph-trace < normalized-pulse.json");
        return ExitCode::FAILURE;
    }
    match trace(io::stdin().lock()).and_then(|output| {
        io::stdout().lock().write_all(&output)?;
        Ok(())
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("graph-trace: {error}");
            ExitCode::FAILURE
        }
    }
}

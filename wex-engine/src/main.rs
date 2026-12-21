//! One bounded snapshot on stdin, one graph report on stdout.
use std::io::{self, Read, Write};
use std::process::ExitCode;
use wex_engine::{graph::MAX_CONFIG_BYTES, runner::run_job};

fn execute() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args_os().len() != 1 {
        return Err("usage: wex-engine < snapshot.json > report.json".into());
    }
    let mut snapshot = String::new();
    io::stdin().take(MAX_CONFIG_BYTES as u64 + 1).read_to_string(&mut snapshot)?;
    let report = run_job(&snapshot, None, &mut Vec::new(), |_, _, _, _, _| {})?;
    let mut output = serde_json::to_vec(&report)?;
    output.push(b'\n');
    io::stdout().lock().write_all(&output)?;
    Ok(())
}

fn main() -> ExitCode {
    match execute() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("wex-engine: {e}");
            ExitCode::FAILURE
        }
    }
}

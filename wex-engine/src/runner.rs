//! Shared format dispatch for offline runs and checkpointed jobs.
use crate::{graph::{self, Report}, mechanism::{Memory, Plan}};
use serde::Deserialize;

pub const ENGINE: &str = "fixed-pulse-v1/0.1.0";


pub const INPUT_GRAPH: &str = "input-graph/0.1.0";
pub const PROBE: &str = "mechanism-probe/0.1.0";

pub fn engine_for(snapshot: &str) -> &'static str {
    #[derive(Deserialize)]
    struct Header { format: String }
    match serde_json::from_str::<Header>(snapshot) {
        Ok(h) if matches!(h.format.as_str(), "capacity-probe-v1" | "clock-probe-v1" | "capacity-probe-v2" | "clock-probe-v2") => PROBE,
        Ok(h) if h.format == "input-graph-v1" => INPUT_GRAPH,
        _ => ENGINE,
    }
}

pub fn run_job(snapshot: &str, saved: Option<(graph::Checkpoint, Option<Memory>)>, edits: &mut Vec<graph::GainEdit>,
           mut after: impl FnMut(usize, &[f64], &Report, &mut Vec<graph::GainEdit>, Option<&Memory>))
    -> Result<Report, graph::Error>
{
    if snapshot.len() > graph::MAX_CONFIG_BYTES {
        return Err(graph::Error::Invalid("specification is too large"));
    }
    if engine_for(snapshot) != PROBE {
        if saved.as_ref().is_some_and(|s| s.1.is_some()) {
            return Err(graph::Error::Invalid("unexpected mechanism state"));
        }
        return graph::run_edited(snapshot, saved.map(|s| s.0), edits,
            |n, values, report, history| after(n, values, report, history, None));
    }
    if !edits.is_empty() { return Err(graph::Error::Invalid("unsupported gain history")); }
    let plan: Plan = serde_json::from_str(snapshot).map_err(graph::Error::Spec)?;
    let checkpoint = match saved {
        Some(s) => Some((s.0, s.1.ok_or(graph::Error::Invalid("missing mechanism state"))?)),
        None => None,
    };
    plan.run(checkpoint, |n, values, report, memory| after(n, values, report, edits, Some(memory)))
        .map_err(graph::Error::Invalid)
}

//! Bounded fixed directed graph pulse kernel. No storage or transport.
//! Layout, mutable mechanisms, replay, and full Node project import are out of scope.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt;

pub const MAX_CONFIG_BYTES: usize = 256 * 1024;
const MAX_NODES: usize = 512;
const MAX_LINKS: usize = 2_048;
const MAX_ROUNDS: usize = 1_000;
const MAX_WATCHES: usize = 32;
const SIGNAL_LIMIT: f64 = 1_000_000_000.0;

#[derive(Clone, Copy, Deserialize)]
enum Format {
    #[serde(rename = "fixed-pulse-v1")]
    FixedPulseV1,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Route {
    Copy,
    Split,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edge {
    from: String,
    to: String,
    weight: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Spec {
    format: Format,
    nodes: Vec<String>,
    edges: Vec<Edge>,
    source: String,
    route: Route,
    amount: f64,
    rounds: usize,
    observers: Vec<String>,
}

#[derive(Debug)]
pub enum Error {
    Spec(serde_json::Error),
    Invalid(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spec(e) => write!(f, "unsupported or malformed fixed pulse specification: {e}"),
            Self::Invalid(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Observation {
    pub cell: String,
    /// Values after each completed round. Index 0 is round 1.
    pub signal: Vec<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub rounds: usize,
    pub clipped_values: usize,
    pub observations: Vec<Observation>,
}

fn valid_id(id: &str) -> bool {
    (1..=48).contains(&id.len())
        && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

/// Evaluate one finite single pulse: inject on round 1, read only previous-round
/// signals at every edge, sum arrivals in input edge order, then clip to +/-1e9.
/// Nodes have unit gain and zero retain/threshold. Observers do not affect the run.
/// Any field outside this format is an error instead of silently approximated.
pub fn run(config: &str) -> Result<Report, Error> {
    run_observed(config, |_, _| {})
}

/// Notify the local runner after a whole round. No control or I/O in the kernel.
pub fn run_observed(config: &str, mut after: impl FnMut(usize, usize)) -> Result<Report, Error> {
    run_from(config, None, |round, _, report| after(round, report.rounds))
}

/// State at a completed round. The next round reads only these values.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    pub round: usize,
    pub values: Vec<f64>,
    pub report: Report,
}

/// Continue without injecting the initial pulse or replaying earlier rounds.
pub fn run_from(
    config: &str,
    saved: Option<Checkpoint>,
    mut after: impl FnMut(usize, &[f64], &Report),
) -> Result<Report, Error> {
    if config.len() > MAX_CONFIG_BYTES {
        return Err(Error::Invalid("specification is too large"));
    }
    let Spec { format: Format::FixedPulseV1, nodes, edges, source, route, amount, rounds, observers } =
        serde_json::from_str(config).map_err(Error::Spec)?;
    if !(1..=MAX_NODES).contains(&nodes.len()) || edges.len() > MAX_LINKS {
        return Err(Error::Invalid("graph size outside supported bounds"));
    }
    if !(1..=MAX_ROUNDS).contains(&rounds) || !(1..=MAX_WATCHES).contains(&observers.len()) {
        return Err(Error::Invalid("round or observer count outside supported bounds"));
    }
    if !amount.is_finite() || amount.abs() > 1_000_000.0 {
        return Err(Error::Invalid("pulse amount outside supported bounds"));
    }

    let mut indices = HashMap::with_capacity(nodes.len());
    for (i, id) in nodes.iter().enumerate() {
        if !valid_id(id) || indices.insert(id.as_str(), i).is_some() {
            return Err(Error::Invalid("invalid or duplicate node identifier"));
        }
    }
    let node = |id: &str| {
        indices.get(id).copied().ok_or(Error::Invalid("node reference does not exist"))
    };
    let from = node(&source)?;
    let mut adjacency = Vec::with_capacity(edges.len());
    let mut unique = HashSet::with_capacity(edges.len());
    let mut degree = vec![0u32; nodes.len()];
    for edge in &edges {
        let (i, j) = (node(&edge.from)?, node(&edge.to)?);
        if !edge.weight.is_finite() || edge.weight.abs() > 100.0 || !unique.insert((i, j)) {
            return Err(Error::Invalid("invalid weight or duplicate edge"));
        }
        adjacency.push((i, j, edge.weight));
        degree[i] += 1;
    }

    unique.clear();
    let mut watch_indices = Vec::with_capacity(observers.len());
    let mut report = Report {
        rounds,
        clipped_values: 0,
        observations: Vec::with_capacity(observers.len()),
    };
    for id in observers {
        let i = node(&id)?;
        if !unique.insert((i, i)) {
            return Err(Error::Invalid("duplicate observer"));
        }
        watch_indices.push(i);
        report.observations.push(Observation { cell: id, signal: Vec::with_capacity(rounds) });
    }

    let (start, mut prev) = if let Some(cp) = saved {
        let valid = |x: &f64| x.is_finite() && x.abs() <= SIGNAL_LIMIT;
        if !(1..=rounds).contains(&cp.round)
            || cp.values.len() != nodes.len()
            || !cp.values.iter().all(valid)
            || cp.report.rounds != rounds
            || cp.report.clipped_values > cp.round * nodes.len()
            || cp.report.observations.len() != report.observations.len()
            || cp.report.observations.iter().zip(&report.observations).zip(&watch_indices)
                .any(|((old, expected), &i)| old.cell != expected.cell
                    || old.signal.len() != cp.round
                    || !old.signal.iter().all(valid)
                    || old.signal.last() != cp.values.get(i))
        {
            return Err(Error::Invalid("invalid pulse checkpoint"));
        }
        report = cp.report;
        (cp.round, cp.values)
    } else {
        (0, vec![0.0; nodes.len()])
    };
    let mut next = vec![0.0; nodes.len()];
    for round in start..rounds {
        next.fill(0.0);
        if round == 0 { next[from] = amount; }
        for &(i, j, weight) in &adjacency {
            let divisor = match route { Route::Copy => 1.0, Route::Split => f64::from(degree[i]) };
            next[j] += (prev[i] / divisor) * weight;
        }
        for value in &mut next {
            if value.abs() > SIGNAL_LIMIT {
                *value = value.clamp(-SIGNAL_LIMIT, SIGNAL_LIMIT);
                report.clipped_values += 1;
            }
        }
        for (&i, observer) in watch_indices.iter().zip(&mut report.observations) {
            observer.signal.push(next[i]);
        }
        std::mem::swap(&mut prev, &mut next);
        after(round + 1, &prev, &report);
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn fixture(feedback: bool) -> Value {
        let mut edges = vec![
            json!({"from":"entry","to":"relay","weight":1.0}),
            json!({"from":"relay","to":"meter","weight":1.0}),
            json!({"from":"meter","to":"lag","weight":1.0}),
        ];
        if feedback { edges.push(json!({"from":"lag","to":"entry","weight":1.0})); }
        json!({
            "format":"fixed-pulse-v1", "nodes":["entry","relay","meter","lag"],
            "edges":edges, "source":"entry", "route":"copy", "amount":1.0,
            "rounds":12, "observers":["entry","meter"],
        })
    }

    fn hits(x: &Observation) -> Vec<usize> {
        x.signal.iter().enumerate().filter_map(|(i, &v)| (v != 0.0).then_some(i + 1)).collect()
    }

    #[test]
    fn removing_feedback_preserves_first_arrival_but_changes_later_rounds() {
        let closed = run(&fixture(true).to_string()).unwrap();
        let cut = run(&fixture(false).to_string()).unwrap();
        assert_eq!(hits(&closed.observations[0]), [1, 5, 9]);
        assert_eq!(hits(&closed.observations[1]), [3, 7, 11]);
        assert_eq!(hits(&cut.observations[0]), [1]);
        assert_eq!(hits(&cut.observations[1]), [3]);
        assert_eq!(closed.observations[0].signal.iter().zip(&cut.observations[0].signal)
            .position(|(a, b)| a != b), Some(4));
    }

    #[test]
    fn weighted_split_uses_outgoing_count_and_prior_round() {
        let mut d = fixture(false);
        d["route"] = json!("split");
        d["observers"] = json!(["relay", "meter", "lag"]);
        d["edges"].as_array_mut().unwrap().push(json!({"from":"entry","to":"lag","weight":-2.0}));
        let report = run(&d.to_string()).unwrap();
        assert_eq!(&report.observations[0].signal[..3], &[0.0, 0.5, 0.0]);
        assert_eq!(&report.observations[1].signal[..3], &[0.0, 0.0, 0.5]);
        assert_eq!(&report.observations[2].signal[..3], &[0.0, -1.0, 0.0]);
    }

    #[test]
    fn rejects_unsupported_capabilities_and_out_of_range_inputs() {
        let mut variants = vec![];
        let mut d = fixture(false); d["format"] = json!("unrecognized"); variants.push(d);
        let mut d = fixture(false); d["route"] = json!("dynamic"); variants.push(d);
        let mut d = fixture(false); d["retain"] = json!(0.5); variants.push(d);
        let mut d = fixture(false); d["edges"][0]["delay"] = json!(2); variants.push(d);
        let mut d = fixture(false); d["edges"][0]["to"] = json!("missing"); variants.push(d);
        let mut d = fixture(false); d["nodes"] = json!(["entry","entry"]); variants.push(d);
        let mut d = fixture(false); d["observers"] = json!(["entry","entry"]); variants.push(d);
        let mut d = fixture(false); let edge = d["edges"][0].clone();
        d["edges"].as_array_mut().unwrap().push(edge); variants.push(d);
        let mut d = fixture(false); d["rounds"] = json!(1001); variants.push(d);
        let mut d = fixture(false); d["amount"] = json!(1000001); variants.push(d);
        assert!(variants.iter().all(|d| run(&d.to_string()).is_err()));
        assert!(run(&" ".repeat(MAX_CONFIG_BYTES + 1)).is_err());
    }
}


#[cfg(test)]
mod continuation {
    use super::*;

    #[test]
    fn feedback_continues_from_next_round_with_prefix_and_clip_count() {
        let input = r#"{"format":"fixed-pulse-v1","nodes":["a","b"],
            "edges":[{"from":"a","to":"b","weight":100},{"from":"b","to":"a","weight":-100}],
            "source":"a","amount":1000000,"route":"copy","rounds":17,"observers":["a","b"]}"#;
        let mut saved = None;
        let baseline = run_from(input, None, |round, values, report| {
            if round == 8 {
                saved = Some(Checkpoint { round, values: values.to_vec(), report: report.clone() });
            }
        }).unwrap();
        let mut executed = Vec::new();
        let resumed = run_from(input, saved, |i, _, _| executed.push(i)).unwrap();
        assert_eq!(executed, (9..=17).collect::<Vec<_>>());
        assert!(baseline.clipped_values > 0);
        assert_eq!(baseline, resumed);
    }
}

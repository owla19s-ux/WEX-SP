//! Bounded fixed directed graph pulse kernel. No storage or transport.
//! Layout, mutable mechanisms, replay, and full Node project import are out of scope.

use serde::{Deserialize, Serialize};
pub use wex_protocol::{Checkpoint, GainEdit, Observation, Report};
use std::collections::{HashMap, HashSet};
use std::fmt;

pub const MAX_CONFIG_BYTES: usize = 256 * 1024;
const MAX_NODES: usize = 512;
const MAX_LINKS: usize = 2_048;
const MAX_ROUNDS: usize = 1_000;
const MAX_WATCHES: usize = 32;
const SIGNAL_LIMIT: f64 = 1_000_000_000.0;

#[derive(Clone, Copy, Deserialize, Serialize)]
enum Format {
    #[serde(rename = "fixed-pulse-v1")]
    FixedPulseV1,
    #[serde(rename = "fixed-pulse-v2")]
    FixedPulseV2,
    #[serde(rename = "input-graph-v1")]
    InputGraph,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Input {
    Periodic(u32),
    Random(u32),
}

fn input_source<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Input>, D::Error> {
    Input::deserialize(d).map(Some)
}

fn next_seed(seed: u32) -> u32 {
    seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223)
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Route {
    Copy,
    Split,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Edge {
    from: String,
    to: String,
    weight: f64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Spec {
    format: Format,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "input_source")]
    input: Option<Input>,
    nodes: Vec<String>,
    edges: Vec<Edge>,
    source: String,
    route: Route,
    amount: f64,
    rounds: usize,
    observers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "parameters")]
    parameters: Option<Parameters>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Parameters {
    gains: Vec<f64>,
    retain: f64,
    threshold: f64,
}

fn parameters<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Parameters>, D::Error> {
    Parameters::deserialize(d).map(Some)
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

fn valid_id(id: &str) -> bool {
    (1..=48).contains(&id.len())
        && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

/// Evaluate one finite single pulse: inject on round 1, read only previous-round
/// signals at every edge, sum arrivals in input edge order, then clip to +/-1e9.
/// V1 has unit gain and zero retain/threshold. V2 applies gain and retention before clipping.
/// Any field outside this format is an error instead of silently approximated.
pub fn run(config: &str) -> Result<Report, Error> {
    run_observed(config, |_, _| {})
}

/// Notify the local runner after a whole round. No control or I/O in the kernel.
pub fn run_observed(config: &str, mut after: impl FnMut(usize, usize)) -> Result<Report, Error> {
    run_from(config, None, |round, _, report| after(round, report.rounds))
}

/// Continue without injecting the initial pulse or replaying earlier rounds.
pub fn run_from(
    config: &str,
    saved: Option<Checkpoint>,
    mut after: impl FnMut(usize, &[f64], &Report),
) -> Result<Report, Error> {
    run_edited(config, saved, &mut Vec::new(), |n, v, r, _| after(n, v, r))
}

pub fn run_edited(
    config: &str,
    saved: Option<Checkpoint>,
    edits: &mut Vec<GainEdit>,
    mut after: impl FnMut(usize, &[f64], &Report, &mut Vec<GainEdit>),
) -> Result<Report, Error> {
    evaluate(config, saved, edits, &mut after, false)
}

fn evaluate(
    config: &str,
    saved: Option<Checkpoint>,
    edits: &mut Vec<GainEdit>,
    mut after: impl FnMut(usize, &[f64], &Report, &mut Vec<GainEdit>),
    validate_only: bool,
) -> Result<Report, Error> {
    if config.len() > MAX_CONFIG_BYTES {
        return Err(Error::Invalid("specification is too large"));
    }
    let Spec { format, input, nodes, edges, source, route, amount, rounds, observers, parameters } =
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

    match (format, input) {
        (Format::FixedPulseV1 | Format::FixedPulseV2, None)
        | (Format::InputGraph, Some(Input::Random(_) | Input::Periodic(1..=1_000_000))) => (),
        _ => return Err(Error::Invalid("invalid graph input")),
    }
    let (mut gains, retain, threshold) = match (format, parameters) {
        (Format::FixedPulseV1, None) => (vec![1.0; nodes.len()], 0.0, 0.0),
        (Format::FixedPulseV2 | Format::InputGraph, Some(p)) if p.gains.len() == nodes.len()
            && p.gains.iter().all(|g| (-100.0..=100.0).contains(g))
            && (0.0..=1.0).contains(&p.retain)
            && (0.0..=SIGNAL_LIMIT).contains(&p.threshold) =>
            (p.gains, p.retain, p.threshold),
        _ => return Err(Error::Invalid("invalid parameters for pulse format")),
    };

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

    if validate_only { return Ok(report); }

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
    // Exactly one draw per completed random round. Bounded by MAX_ROUNDS.
    let mut seed = if let Some(Input::Random(initial)) = input {
        (0..start).fold(initial, |seed, _| next_seed(seed))
    } else { 0 };
    let mut cursor = 0;
    for round in start..=rounds {
        while let Some(edit) = edits.get(cursor) {
            if edit.after_round > round { break; }
            let i = node(&edit.cell)?;
            if !matches!(format, Format::FixedPulseV2 | Format::InputGraph) || edit.after_round == 0 || edit.after_round >= rounds
                || edit.revision == 0 || edit.before != gains[i]
                || !(-100.0..=100.0).contains(&edit.gain)
                || !matches!(edit.source.as_str(), "engine-page" | "manager")
                || (cursor > 0 && (edits[cursor-1].after_round > edit.after_round
                    || edits[cursor-1].revision >= edit.revision))
            {
                return Err(Error::Invalid("invalid gain history"));
            }
            gains[i] = edit.gain;
            cursor += 1;
        }
        if round == rounds { break; }
        next.fill(0.0);
        next[from] = match input {
            Some(Input::Random(_)) => {
                seed = next_seed(seed);
                amount * (f64::from(seed) / 4_294_967_296.0)
            }
            Some(Input::Periodic(period)) if round % period as usize == 0 => amount,
            None if round == 0 => amount,
            _ => 0.,
        };
        for &(i, j, weight) in &adjacency {
            let divisor = match route { Route::Copy => 1.0, Route::Split => f64::from(degree[i]) };
            next[j] += (prev[i] / divisor) * weight;
        }
        for (i, value) in next.iter_mut().enumerate() {
            if matches!(format, Format::FixedPulseV2 | Format::InputGraph) {
                *value = *value * gains[i] + retain * prev[i];
            }
            if value.abs() > SIGNAL_LIMIT {
                *value = value.clamp(-SIGNAL_LIMIT, SIGNAL_LIMIT);
                report.clipped_values += 1;
            }
            if value.abs() < threshold { *value = 0.0; }
        }
        for (&i, observer) in watch_indices.iter().zip(&mut report.observations) {
            observer.signal.push(next[i]);
        }
        std::mem::swap(&mut prev, &mut next);
        after(round + 1, &prev, &report, edits);
    }
    if cursor != edits.len() { return Err(Error::Invalid("unapplied gain change")); }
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


#[cfg(test)]
mod parameters_v2 {
    use super::*;
    use serde_json::json;

    #[test]
    fn signed_feedback_matches_independent_trace() {
        let input = json!({"format":"fixed-pulse-v2","nodes":["a","b"],
            "edges":[{"from":"a","to":"b","weight":-1},{"from":"b","to":"a","weight":1}],
            "source":"a","route":"copy","rounds":8,"amount":1,"observers":["a","b"],
            "parameters":{"gains":[1,2],"retain":0.5,"threshold":0.25}});
        let report = run(&input.to_string()).unwrap();
        assert_eq!(report.observations[0].signal, vec![1.,0.5,-1.75,-2.875,1.0625,7.53125,5.140625,-11.8046875]);
        assert_eq!(report.observations[1].signal, vec![0.,-2.,-2.,2.5,7.,1.375,-14.375,-17.46875]);
    }

    #[test]
    fn threshold_is_strict_and_parameters_are_versioned() {
        let mut input = json!({"format":"fixed-pulse-v2","nodes":["a"],"edges":[],
            "source":"a","route":"copy","rounds":4,"amount":-1,"observers":["a"],
            "parameters":{"gains":[1],"retain":0.5,"threshold":0.5}});
        assert_eq!(run(&input.to_string()).unwrap().observations[0].signal, vec![-1.,-0.5,0.,0.]);
        for (field, value) in [("gains",json!([])),("gains",json!([101])),
                ("retain",json!(1.1)),("threshold",json!(-1)),("extra",json!(1))] {
            let mut bad = input.clone();
            bad["parameters"][field] = value;
            assert!(run(&bad.to_string()).is_err());
        }
        input["format"] = json!("fixed-pulse-v1");
        assert!(run(&input.to_string()).is_err());
        input["parameters"] = json!(null);
        assert!(run(&input.to_string()).is_err());
    }
}

/// Expand an ordered list of independent overrides. Validate every snapshot
/// before admitting any work. Missing values inherit the base, null is invalid.
pub fn batch_snapshots(json: &str) -> Result<Vec<String>, Error> {
    expand_batch(json, false)
}

/// Research-only compact edge masks. The legacy batch API rejects this field.
pub fn edge_batch_snapshots(json: &str) -> Result<Vec<String>, Error> {
    expand_batch(json, true)
}

fn expand_batch(json: &str, masked: bool) -> Result<Vec<String>, Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Batch {
        base: Spec,
        cases: Vec<Case>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Case {
        #[serde(default, deserialize_with = "field")]
        seed: Option<u32>,
        #[serde(default, deserialize_with = "field")]
        mask: Option<u64>,
        #[serde(default, deserialize_with = "field")]
        amount: Option<f64>,
        #[serde(default, deserialize_with = "parameters")]
        parameters: Option<Parameters>,
    }
    fn field<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
        T::deserialize(d).map(Some)
    }
    if json.len() > MAX_CONFIG_BYTES { return Err(Error::Invalid("batch too large")); }
    let Batch { base, cases } = serde_json::from_str(json).map_err(Error::Spec)?;
    if !(1..=64).contains(&cases.len()) { return Err(Error::Invalid("expected 1 to 64 cases")); }
    let template = serde_json::to_string(&base).map_err(Error::Spec)?;
    let check = |s: &str| evaluate(s, None, &mut Vec::new(), |_,_,_,_| {}, true).map(|_| ());
    check(&template)?;
    let mut snapshots = Vec::new();
    let mut total = 0;
    for case in cases {
        let mut spec: Spec = serde_json::from_str(&template).map_err(Error::Spec)?;
        match (masked, case.mask) {
            (false, None) => (),
            (true, Some(mask)) if (1..=63).contains(&spec.edges.len())
                && mask < (1u64 << spec.edges.len()) => {
                let mut bit = 1u64;
                spec.edges.retain(|_| {
                    let included = mask & bit != 0;
                    bit <<= 1;
                    included
                });
            }
            _ => return Err(Error::Invalid("unexpected or invalid edge mask")),
        }
        if let Some(seed) = case.seed {
            if !matches!(spec.input, Some(Input::Random(_))) {
                return Err(Error::Invalid("seed requires a random input graph"));
            }
            spec.input = Some(Input::Random(seed));
        }
        if let Some(amount) = case.amount { spec.amount = amount; }
        if let Some(parameters) = case.parameters { spec.parameters = Some(parameters); }
        let snapshot = serde_json::to_string(&spec).map_err(Error::Spec)?;
        total += snapshot.len();
        if total > 1024 * 1024 { return Err(Error::Invalid("expanded batch exceeds 1 MiB")); }
        check(&snapshot)?;
        snapshots.push(snapshot);
    }
    Ok(snapshots)
}

#[cfg(test)]
mod edge_batch_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn masks_are_bounded_and_research_only() {
        let mut data = json!({
            "base":{"format":"fixed-pulse-v1","nodes":["a","b"],"source":"a",
                    "route":"copy","observers":["b"],"amount":1,"rounds":3,
                    "edges":[{"from":"a","to":"b","weight":1}]},
            "cases":[{"mask":0},{"mask":1}]
        });
        assert!(batch_snapshots(&data.to_string()).is_err());
        let snapshots = edge_batch_snapshots(&data.to_string()).unwrap();
        assert_eq!(snapshots.len(), 2);
        for cases in [json!([{}]), json!([{"mask":2}]), json!([{"mask":null}]),
                      json!([{"mask":1,"unknown":1}]), json!(vec![json!({"mask":0});65])] {
            data["cases"] = cases;
            assert!(edge_batch_snapshots(&data.to_string()).is_err());
        }
    }
}

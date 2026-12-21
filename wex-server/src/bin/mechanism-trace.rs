//! Bounded synthetic mechanism runner. No graph format or network changes.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{self, Read};
use wex_sp_parity::{capacity::Receiver, clock::ClockPair, graph::MAX_CONFIG_BYTES};

#[derive(Deserialize)]
#[serde(tag = "format", deny_unknown_fields)]
enum Plan {
    #[serde(rename = "capacity-probe-v1")]
    Capacity { capacity: f64, depth: usize, inputs: Vec<[f64; 2]> },
    #[serde(rename = "clock-probe-v1")]
    Clock { inputs: Vec<[i32; 3]> },
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Snapshot<S> {
    round: usize,
    state: S,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    plan: Plan,
    until: usize,
    #[serde(default, deserialize_with = "checkpoint")]
    checkpoint: Option<Value>,
}

fn checkpoint<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    let value = Value::deserialize(d)?;
    if !value.is_object() { return Err(serde::de::Error::custom("expected checkpoint object")); }
    Ok(Some(value))
}

fn run<S, I>(
    mut state: S, inputs: Vec<I>, until: usize, checkpoint: Option<Value>,
    step: impl Fn(&mut S, I) -> Result<Value, &'static str>,
) -> Result<Value, &'static str>
where
    S: Serialize + serde::de::DeserializeOwned + PartialEq,
    I: Copy,
{
    if inputs.len() > 1000 || until == 0 || until > inputs.len() {
        return Err("invalid trace bounds");
    }
    let mut start = 0;
    if let Some(saved) = checkpoint {
        let cp: Snapshot<S> = serde_json::from_value(saved).map_err(|_| "invalid checkpoint")?;
        if cp.round == 0 || cp.round >= until {
            return Err("invalid resume round");
        }
        // Validate against deterministic prefix before accepting external state.
        for &input in &inputs[..cp.round] {
            step(&mut state, input)?;
        }
        if state != cp.state { return Err("checkpoint differs from replay"); }
        start = cp.round;
        state = cp.state;
    }
    let mut frames = Vec::with_capacity(until - start);
    for (i, &input) in inputs[start..until].iter().enumerate() {
        frames.push(json!({"round": start + i + 1, "observation": step(&mut state, input)?}));
    }
    Ok(json!({"frames": frames, "checkpoint": Snapshot { round: until, state }}))
}

fn execute() -> Result<Value, &'static str> {
    let mut bytes = Vec::new();
    io::stdin().take(MAX_CONFIG_BYTES as u64 + 1).read_to_end(&mut bytes)
        .map_err(|_| "cannot read plan")?;
    if bytes.len() > MAX_CONFIG_BYTES { return Err("plan too large"); }
    let Request { plan, until, checkpoint } = serde_json::from_slice(&bytes)
        .map_err(|_| "invalid mechanism request")?;
    match plan {
        Plan::Capacity { capacity, depth, inputs } => {
            if depth > 1000 || capacity > 1e9 || inputs.iter().flatten().any(|x| x.abs() > 1e9) {
                return Err("capacity plan outside bounds");
            }
            run(Receiver::new(capacity, depth)?, inputs, until, checkpoint, |state, input| {
                let tick = state.step(input)?;
                Ok(json!({"actual": tick.actual, "pending": tick.pending,
                    "dropped": tick.dropped, "batches": state.waiting_batches()}))
            })
        }
        Plan::Clock { inputs } => run(ClockPair::default(), inputs, until, checkpoint, |state, input| {
            let rising = state.advance(input);
            Ok(json!({"rising": rising, "outputs": state.outputs()}))
        }),
    }
}

fn main() {
    match execute() {
        Ok(result) => println!("{result}"),
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(1);
        }
    }
}
